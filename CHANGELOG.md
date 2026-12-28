# Changelog

All notable changes to Kage are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project
follows [Semantic Versioning](https://semver.org/spec/v2.0.0.html). A
version's date is the day, in UTC, its tag was made.

## [Unreleased]

### Fixed

- **A crawl's page whose document could not be read says so:** `missing` names
  `extract` with the reason, its `links` are null, and the crawl counts it as
  `failed`, not as a page without links. Where a browser brought the links
  without the document, the crawl goes on along them.
- **A `scroll` step with `human: false` no longer succeeds before the page has
  moved (F743).** In Chrome that could be so where the browser drew nothing for
  half a second: the page moved later, on top of the next step's scroll. A page
  that draws nothing until the step's time is over now fails the step.

## [3.0.4] - 2026-12-28

Kage 3.0.4 mends small things that 3.0.3 left open. Nothing in the database or
the configuration has to change. Kage and its sidecars must be of the same
release: update them together. "Changed" has what a caller may notice.

### Changed

- **`missing` names `extract` where a page's document could not be read,** with
  the reason, for a fetch and for a capture of a flow. Such a page was `ok` with
  `extract: null`, as one that has no document is. A result whose reading
  failed inside Kage is no longer kept in the cache.
- **A `POST /v1/fetch` that waits for its turn in a session whose persona is
  retired is answered `404 session_not_found` (F711),** as later ones are. It was
  `200` with `provider_error` and `no_persona`.
- **The answer to a failed visit or flow waits 20 s at most for its browser to
  close.** A sidecar that did not answer could hold it for up to
  `sidecar.timeout` (330 s).

### Fixed

- **A window that a page opens without a place of its own on a macOS persona in
  Firefox is below the menu bar at once,** and no longer some milliseconds
  later. One line more stands in the browser's driver for it (ADR 0021): a
  machine that runs the Firefox sidecar without its image runs
  `just setup-camoufox` again.
- **A click on an element that slid away under the button is no longer `ok`
  without having reached it where the page says so only after more than a second
  (F739):** because it is busy, or, in Chrome, because it had asked for another
  page and the answer was none. The step waits up to five seconds for such a
  page and presses again. On a page that is busy for three or four seconds a
  click that hit can take about a tenth of a second longer. Where the answer
  never comes, the step takes about 8 s now, not 3 s.
- **In Firefox a flow no longer ends on the page before the one a clicked link
  leads to where the page was busy as it was clicked (F741),** for up to five
  seconds.
- **A `click`, a `hover` or a `type` on an element in a part of the page that
  scrolls no longer fails with `element_not_reachable` because a list in that
  part takes the wheel.** The hand moves off the list. Where the list leaves no
  room beside it and is no longer than six windows, the hand turns it to its
  end.
- **With `human: false` a step takes every selector the browser takes (F701),**
  `*|a` and `div[title` among them. The browser's driver did not know them, and
  the step failed at once.
- **In Chrome a page that opened a `mailto:` or `tel:` link no longer has that
  link as its `unanswered_url`.** No site was asked for it.
- **A flow that was not let act because the database was away for a moment is
  run again.** A note left behind could refuse every further attempt, and the
  request ended `flow_not_permitted`.

## [3.0.3] - 2026-12-28

Kage 3.0.3 mends what a flow said of a click that missed and of a page that
could not be loaded, and has the window of a macOS persona in Firefox begin
where a Mac has it. Nothing in the database or the configuration has to change.
Kage and its sidecars must be of the same release: update them together.
"Changed" has what a caller may notice.

### Changed

- **In Firefox a click to an error answer that names a file fails its step
  (F735),** as in Chrome: `navigation_failed`, and the flow ends there. The
  `final` item has that answer's address and `status`. Before, the click was
  `ok` after up to 3.4 s, and the flow ended on the page before with its `200`.
- **A click that missed, because its element slid away under the button, fails
  its step where the page then takes the element out.** It was `ok` before.
- **In Chrome a `back` straight after a click comes sooner,** as the click is
  done sooner. Where the clicked page had the time to come before, the step now
  goes back from the page the click was on, or says `there is no page to go back
  to` on the first page of a tab. Put a `wait_for` of the clicked page between
  the two.
- **The window of a macOS persona in Firefox begins below the menu bar,** for a
  stored persona from its next start on.

### Fixed

- **A click that missed is no longer taken for one that hit (F736).** On a link
  that slides away under the button that was so in Chrome about once in 600
  presses. The page is asked before the button goes down and answers as it
  comes up.
- **A click in Chrome to a page that is slow to answer is done up to a second
  sooner (F700):** the look at what became of the press waited for that page. A
  click on a drop-down list, or on a page that stops the press itself, takes
  about 0.3 s longer in return.
- **A page that goes on by itself right after a press that missed is not waited
  out:** the step is `ok` on the page it went to. It often failed there after
  about 12 s.
- **A step on the browser's own error page fails at once with
  `navigation_failed` and the address (F737),** as after a click to an address
  that answered late and could not be loaded. A `scroll` in Chrome was `ok`
  there, and a `click`, a `type` or a `hover` waited its whole time and failed
  with `no element matched`.
- **A step under which the page went away says so,** in place of the browser
  driver's `Execution context was destroyed`.

## [3.0.2] - 2026-12-28

Kage 3.0.2 has what was left open when 3.0.1 went out. Nothing in the
database or the configuration has to change. Kage and its sidecars must be of
the same release: update them together. "Changed" has what a caller may
notice: a job at level 0 that waits, and a Firefox flow that fails at a step
that was `ok` before.

### Added

- **The browser self-test names what is behind CreepJS's "like headless".**
  The finding read `6%`; it reads `6% (prefersLightColor)`, worked out from
  the hash the page prints beside the share.

### Changed

- **Level 0 waits while the pool has plain exits of its own and none is
  usable** (`plain_exit_unavailable`). A site without an exit yet left by its
  scout's address before, and later by an exit's, and saw two addresses. A
  plain exit that will not come back has to be taken off the list, or retired
  with `kage proxy retire`, for sites to leave by their scouts again.
- **The mouse comes over the page on every visit at level 3, however short
  (F724).** A visit with `scroll_depth: 0` and a dwell of a few seconds moved
  it not at all, nor did one that came by a link. `behavior.moves` counts the
  movements of an idle hand, too. A flow is no visit in this.
- **A visit that scrolls takes the persona's own time before it begins,**
  about 0.7 s.
- **A Firefox window that would cover the whole screen ends above the taskbar,
  as a maximised one does,** for a stored persona from its next start on.
- **The sidecar contract is 2.1.1:** what it says of the idle hand's
  movements, no field.
- **In Firefox too a click that leads where the browser can load nothing fails
  its step (F731),** as in Chrome: an error answer with no content, or a
  connection closed without one. Before, it was `ok`. The step is
  `navigation_failed`, at once, no later step runs, and the `final` item has
  the address, and the `status` where one came. A flow whose last click leads
  there ends as failed now.

### Fixed

- **A row further down in a menu that opened beside the pointer can be clicked
  (F699).** The pointer left the row that held the menu open, and the step
  failed with `#r is in the page but not shown`.
- **A `back` right after a click is `ok` only where the tab went back (F734).**
  On the first page of a tab there is nothing to go back to, and Firefox goes
  on with the clicked page. The flow ended on that page as a success with a
  `status` of `null`, or waited out its time where the page was an empty error.
  The step fails now, says which page came, and that page has its status. Where
  the clicked page could not be loaded the step is `navigation_failed`, with
  its address and status. In Chrome it said `there is no page to go back to`
  there, after the tab had gone back.
- **A Firefox flow no longer waits for a page that will not come (F729),**
  where an error answer names a file or ends right behind its head.

## [3.0.1] - 2026-12-28

Kage 3.0.1 has the fixes of a second round on the released 3.0.0: a thousand
small checks, each on a running Kage with both real browsers, and what the
first round had left open. Nothing in the database or the configuration has to
change. Kage and its sidecars must be of the same release: update them
together. "Changed" lists what is refused now and was not before.

### Changed

- **What no browser takes for a CSS selector is refused (F701).** `//h1` or
  `text=Login` as `wait.selector`, or as the `selector` of a flow's step, is
  `422 validation_failed` before anything is asked. What only the persona's
  own browser refuses ends `provider_error` with the new reason
  `invalid_selector`: no site was asked and nothing is tried again. In Chrome
  it was a failed navigation, tried again and counted against the site;
  Firefox's driver took some of them for a language of its own.
- **A capture of a flow returns the parts its step asked for (F710),** and the
  page a flow ends on those the flow asked for. A stored result gave
  everything that was kept, headers among it.
- **`visitors` above 1 beside a `session_id` is refused (F709),** for a batch
  and a crawl: a session is one persona. A job that 3.0.0 accepted still runs.
- **A wrong member in the `defaults` of a batch is always refused,** also
  where every item has a value of its own for it. The refusal names it as
  `defaults.<member>`.
- **`level: null` is `validation_failed` and names the field (F714).** It was
  `level_required`, and in an item of a batch it undid the level of the
  `defaults`.
- **A site that does not answer a flow is `navigation_failed`,** as for a
  visit. It was `connection_failed` or `navigation_failed`, by whether the
  browser named the site or the proxy.
- **Commands refuse what they passed over.** `kage selftest http --persona`
  takes no `--platform`, `kage selftest browser --persona` no `--idle-before`,
  `kage proxy health --id` no retired proxy, and `kage config check` no
  `selftest.http.echo_ca_file` without a certificate.
- **The sidecar contract is 2.1.0:** `DELETE /v1/contexts/{id}?end=true`
  closes a browser that is still busy.
- **In Chrome, a click that leads to an empty error answer always fails its
  step.** Where a site answers with a `404` or `500` and nothing in it, Chrome
  shows its own error page, and the step is `navigation_failed`, as for any
  address the browser could not load. Before, it was `ok` most of the time, by
  which of the two came first.
- **A capture of a flow waits for the page to load,** 4 s at most and once for
  each page: an `extract`, a `screenshot`, a `pdf` and the page a flow ends
  on. A flow whose last step sends the tab on ends later for it. A `wait_for`
  of a `selector` or a `url` says that the page is ready, and nothing waits
  for its load after it. A click or a key waits for it too where the
  page answers within 1.2 s, never past the step's own `timeout_ms`: what is
  still loading then is no failure of the step.

### Fixed

- **What a flow gives is the page its steps led to, once it has loaded (F726,
  F727, F730, F732).** A flow that ended, or captured something, right after a
  click, a key, a `select` or a page that went on by itself could be given the
  page before, or the new one before its scripts had run, as a success; for an
  empty error answer in Firefox also the browser's own error page. It came
  with sites that take some tenths of a second to answer and with machines of
  few CPUs, most of all after a redirect, in both browsers.
- **A flow's `select` finds an option far down a long list in a few seconds
  (F698).** A year two hundred places away ran out of the step's 30 seconds
  and ended the flow. Only an option far from both ends of a list whose
  options begin alike, or cannot be typed on the persona's keyboard, still
  takes as long as before: give that step a longer `timeout_ms`.
- **A menu that opens under the pointer stays open on the way to the row
  beside it (F699).** In a menu of low rows the pointer now and then left the
  row, the menu closed, and the step failed with `#l is in the page but not
  shown`.
- **A `click` is no longer `ok` where the element slid away under the button
  (F700).** A link in a running line could move on while it was pressed, and
  nothing opened. The click is tried again for as long as the step has time,
  then fails with `#n did not stay where it was`.
- **Nor is a `click` that no press reaches.** A link or a button with
  `pointer-events: none` is waited for as one that is `disabled` is, and the
  step says at the end that no press reaches it.
- **An element beyond a long list is reached.** The wheel turned the list the
  pointer lay on, and the step failed with "cannot be scrolled into view".
- **`back` that closes a layer of the page is `ok`.** A drawer or a large
  picture with an entry of the history and no address of its own closed, and
  the flow ended all the same.
- **A flow's result says what the persona did over the whole flow (F705):**
  `dwell_ms`, `moves` and `notches`. They were null, or the time that was
  asked for.
- **A page that opens an app by way of a redirect is given as it is (F689,
  F690).** Where a script went to an address that redirects to `mailto:` or
  `tel:`, Firefox's page was refused as `ssrf_denied`, a later wait for an
  element ran out its time, and a page that did so while it loaded was waited
  for to the end of its `timeout_ms` in either browser.
- **A font that never arrives costs the screenshot and not the page (F702).**
  In Firefox the whole fetch ended `timeout`. After 15 s the screenshot is
  named in `capture_notes`, and the page stays `ok`.
- **A `4xx` that the browser would have to save as a file is the site's answer
  (F704)** with its status, over plain `http` as well. It was a failed
  navigation and tried again.
- **Redirects that lead round in a circle are `too_many_redirects` in a
  browser too,** and not tried again.
- **`redirects` no longer lists a page the browser did not leave:** a `300` or
  `305` with a `Location`, and in Chrome a redirect with an empty one.
- **A server that stops closes every browser,** also one that is still busy or
  starting, and takes 30 s at most for it. A busy one stayed open until the
  sidecar's idle limit.
- **A Chrome that hangs as it starts is given up after 20 s.** Nothing limited
  that wait.
- **A long page in Chinese or Japanese is no longer called thin (F691).**
  `word_count` counts every letter of Chinese, Japanese, Thai, Lao, Khmer and
  Burmese as a word, for these are written without spaces. A whole article
  counted six words, was `thin_content` and was never kept in the cache.
- **The values of a table stay under their columns (F692).** Where a cell
  spans columns or rows, the markdown has empty cells for what it covers.
- **An ordered list has the numbers the page shows (F693):** an item's own
  `value` is read, and a `reversed` list counts down.
- **A headline beside the main content is the first of `headings` (F694).**
  The documents promised it, and it was nowhere. It is still not in `text` and
  `markdown`.
- **10 to the power of 6 is no longer "106" (F696).** Exponents of digits and
  signs are written as superscripts (10⁶, mc²), and the fractions of a formula
  as 1/2.
- **A page that is only a script's shell or a captcha's box is known by any
  HTML (F697),** with single quotes or none around an attribute as well. Such
  a shell counted as a blank page.
- **A fetch's answer has U+FFFD for a zero character** that a page's JSON-LD
  names, as its stored result has.
- **A session's idle time begins at the end of its last fetch (F713).** It
  began at the start, so a session could end during a slow page of its own.
- **A session whose persona was retired says so to the page that waited, too
  (F711):** `session_not_found`, as for the pages after it. It was
  `no_persona`.
- **A fetch that is carried on as a job is asked of its site once** where
  something fails inside Kage. It ends `internal`, as a page of a job does;
  after a panic with the database away, or any other error, the site was asked
  again.
- **A flow that acted keeps the outcome of the attempt it acted in** where the
  job's deadline or a lost worker ends it. It was `provider_error`.
- **A crawl and its `max_pages` are stored together.** A caller whose
  connection broke in between saw `max_pages: 0`, and the crawl counted as
  `jobs.max_items` pages of the key.
- **A job goes on where the database is away for a moment.** An event of its
  progress is stored later and no longer lost, and a job whose end cannot be
  written is given back at once.
- **A webhook delivery that fails inside Kage no longer silences its
  receiver** until a restart.
- **What a flow captured is stored only while its job is held.** A worker that
  had lost the job left results that no item names.
- **The attempts of a fetch that is carried on as a job count for the key's
  volume advisory.** `read_today` of the next one was too low.
- **A job that was cancelled or expired before it ran has no `started_at`
  (F706).**
- **A crawl refused for a pattern in `allow` or `deny` says which one it is,**
  as `item`, or how many are allowed, as `maximum` (F708).
- **A proxy is not blamed where the database did not say the route.** Such an
  attempt was `proxy_failed`: the persona was set aside and the pool probed
  the proxy. It is `store_unavailable` now and costs no retry.
- **A proxy's refusal of a host with a dot at its end is told as the
  proxy's,** and not as the site's failure.
- **Level 0 says `plain_exit_unavailable` where the scout's address is another
  proxy's too.** It said `proxy_failed`.
- **The answer to a `HEAD` at levels 0 and 1 keeps `Content-Encoding` and
  `Content-Length`.**
- **The IPv6 address of a declared proxy may stand in brackets.** It was
  accepted, and no connection to it could be made.
- **The http cookies and assets of a retired persona are always deleted,**
  also where the database went away in between.
- **A wait drawn from a pacing profile is at most ten years (F688),** as every
  other time in the configuration.
- **`kage fetch --output` keeps an earlier file when the fetch fails.** It
  says before the site is asked that a file cannot be written, and takes a
  device such as `/dev/null`.
- **Ctrl-C in `kage selftest http` and `kage selftest browser` closes the
  browser they opened.** It stayed until the sidecar's idle limit.
- **`kage fetch --json` says the `level` of the fetch (F715),** as its runbook
  promised.
- **Of two reloads of the policies at the same moment the newer reading
  wins.**
- **A failed export of traces is one warning in the log (F716).** The tracing
  library's error about the same export stood beside it.
- **The retention job removes the empty folders the sidecars leave.**
- **The warnings about proxies without a country come only where their list is
  in force.**
- **The log of a fetch at level 0 or 1 names the host as it is.** It said
  `Some("...")`.
- **Images built from a checkout made under `umask 077` work.** Kage's user
  could not read the policy files there, and a sidecar did not start.
- **Running an older release's workflow again no longer takes the image tags
  back.** `latest` and `X.Y` stay with a newer version.
- **With `just dev`, `kage serve` gets every setting that the compose file
  gives Kage from `deploy/.env`.** `KAGE_EGRESS_MODE`,
  `KAGE_STATIC_LIST_FILE`, `KAGE_LIST_SOURCES_FILE`, the two browser majors
  and `KAGE_FIREFOX_GENERATOR` did not reach it, so it ran with the proxy pool
  also where the file said `direct`.
- **The documents say what was missing or wrong:** under `egress.mode: direct`
  the host's address is read at the start and once per `geo_interval`, and
  `host_ip_refresh` is unused (F717); a batch or a flow posts no
  `job.progress` for its last item (F712); an item of a batch has no
  `session_id` (F707); only a `<time>` marked as the page's date gives
  `published_at` and `modified_at` (F695); neither a screenshot nor a PDF
  waits for lazily loaded pictures (F703); a crawl does not go on from a page
  that a redirect took off its sites (F720); `provider_error` with a reason
  does not mean that no site was asked (F719); Firefox lists in `xhr` a
  cross-origin answer that the page itself may not read, Chrome does not
  (F721); `/readyz` asks no sidecar while Kage has no proxy provider; the
  quotation marks of a `<q>` are not in the text; and
  `security.expose_set_cookie` changes no result that is already stored.

## [3.0.0] - 2026-12-27

3.0.0 drops what Kage kept only for the sake of older releases, and has the
fixes of a QA round that used the running Kage with both real browsers. Four
things to know before an upgrade: it starts with an empty database, so API
keys, jobs, sessions and personas stay behind; Kage and its sidecars must be
of the same release; Kage reads no `robots.txt` any more; and a `POST` is
sent once unless its caller gives `max_retries`. "Breaking" below has the
rest, and `docs/runbooks/fetching.md`, "Upgrading from 2.x", the way.

### Breaking

- **3.0.0 starts with an empty database.** It does not take over that of an
  earlier release: `kage migrate` and every command that reads the database
  refuse it, change nothing in it and say so. The migrations are one initial
  schema now, and no command moves the data. The API keys, jobs, results,
  sessions and the audit trail stay behind, and so do the personas: each
  address gets a new one, so a site that knew the old one meets another
  browser there, without its cookies. Kage also forgets which site had met
  which address as a program. Let the open jobs end before you stop the old
  release, and keep its backup: `docs/runbooks/fetching.md`, "Upgrading from
  2.x".
- **Kage and its sidecars must be of the same release.** The sidecar
  contract is 2.0.0, and Kage works only with a sidecar that speaks its own
  version, whether the other one is older or newer. Before, an older sidecar
  was used for what it still understood. Now nothing is asked of it: a page
  at level 2 or 3 ends `provider_error` with the new reason
  `other_contract`, and the log and an admin request name both versions.
  Build and start the sidecars together with Kage.
- **`/readyz` names a sidecar of another release in the new
  `mismatched_sidecars`.** Each entry has `engine`, `sidecar_contract` and
  `kage_contract`. Such a sidecar no longer counts for `checks.sidecar`, so
  `/readyz` is `503` when no sidecar of this release answers.
- **Contract 2.0.0, for whoever calls a sidecar directly.** Fields that were
  optional for the sake of older sidecars are required, `null` where a visit
  has none: of a page `documents`, `documents_truncated`,
  `documents_unanswered`, `unanswered_url`, `download`, `missing`,
  `capture_notes` and its behavior's `consent`; `opened_tabs` of a flow's
  step; `attempts` of a self-test's page; the settings lists of `consent`;
  and `generator` of a persona to generate, which Firefox needs by name.
- **A flow that has clicked or typed is never run again by itself (F388).**
  After a wall, a timeout or a lost server, a flow was run again from its
  first step, and a form it had sent was sent twice. One that has clicked,
  typed, pressed a key or selected now ends with what stopped it, and the
  result's `reason` is `flow_acted` beside the outcome: whether it runs again
  is yours to say. Kage writes down that a flow acts before its first click
  (`requests.acted_at`), so this holds for one whose server died as well.
  Flows that only open, scroll and read pages are repeated as before (D63,
  ADR 0026).
- **A flow whose browser ended says `browser_ended` (F388),** whether it had
  acted or not.
- **Kage reads no `robots.txt` any more (D64).** No person's browser asks for
  the file, so the request marked the address that made it. Everything about
  it is gone, and each name is refused like any unknown one: `robots` in a
  request, in an item or the `defaults` of a job and in
  `policies/domains.yaml`, the section `robots:` of `kage.yaml`
  (`KAGE__ROBOTS__*`) and `kage fetch --robots`. A result has no `robots`,
  the outcome `robots_denied` and the codes and reasons `robots_enforced`,
  `robots_ignored`, `robots_unavailable`, `robots_no_scout` and
  `crawl_delay` do not exist, nor do `kage_robots_requests_total` and
  `kage_robots_denied_total`. **A site whose policy said `robots: enforce` is
  read without regard to its file**: keeping to a site's rules is yours now,
  with a crawl's `allow` and `deny` and with what you ask for.
- **A crawl looks for sitemaps at `/sitemap.xml` only**, and at what an index
  there names. One that only a `robots.txt` named is not found: name it in
  the crawl's new `sitemaps`.
- **`robots.scout_quarantine` is `egress.scout_quarantine`**, and the
  constraint of a `409 session_persona_conflict` that was `robots.scout` is
  `site.scout`.
- The Grafana dashboard `kage-cache-robots` is `kage-cache`. Grafana keeps
  the old one, with empty panels: delete it by hand.
- **Every stored request has a level, and the column `requests.render` is
  gone.** The level decides the path, so nothing else stored it; a query of
  your own reads `requests.level`, or `attempts.render` for the path an
  attempt took.
- **`render` in `domains.yaml` and `escalate` in a block signature are
  unknown keys like any other.** A file with one was refused before and
  still is; the message now names the key instead of saying what took its
  place (`min_level`, and nothing).
- **Kage serves the emulation profiles `chrome_149`, `firefox_151` and
  `firefox_156` only.** Those of Chrome 142 to 148 and Firefox 144 to 150,
  which no browser Kage ships uses, are unknown now: as
  `proxies.health.profile`, as `kage selftest http --profile`, and as the
  major of an engine, where `kage config check` refuses them.
  `http.exact_profiles` of that command lists one major per browser.
- **A Chromium persona claims Linux, and nothing else.**
  `engines.chromium.allow_cross_os_claims` and the sidecar's
  `SIDECAR_ALLOW_CROSS_OS_CLAIMS` are gone: a configuration that still names
  the first is refused, so take the line out. `personas.mix` may name
  chromium on linux only, whatever the weight. With the switch goes the
  script Kage put into the pages of such a persona, which its own workers
  contradicted (ADR 0009). In the sidecar's contract `inject`,
  `script_sha256` and the error `cross_os_claim_disabled` are gone; another
  claim is `invalid_request`.
- **An old copy of the probe page fails the self-test.** It got a warning for
  what it does not report. Now the new check `probe.complete` names every
  missing value and fails, and a persona whose self-test fails is cooled. If
  you host a copy of `tests/fixtures/site/probe/`, update it before Kage.
- **`referer_strategy` is gone.** It named three ways into a page, of which
  only one ever happened: `direct` and `none` typed the address alike, and
  `search_engine` did too, for want of a results page. A policy file or a
  request's `behavior` that still names it is refused, and a result's
  `behavior` no longer has it: take the key out of `domains.yaml` and of
  your requests. Where you had set `none`, a site sees two things it did
  not: a crawl in a browser clicks its links instead of typing every
  address, and on the http path a later page of a visit names the page
  before it as its `Referer`, as a browser does after a click. Both were
  so by default. A typed address still names none, and another origin is
  still told no more than the origin.
- **A flow's `press` takes the keys a page hears, and no others.** `F1`,
  `F3`, `F6`, `F7`, `F10`, `F11`, `F12` and `ContextMenu`, whatever is
  held with them, `Alt` with nothing after it, and `Tab` with `Control`
  are the browser's own. A flow that presses one is refused with
  `validation_failed`, which names the step; with `human: false` too
  (spec §10.5).
- **A `Tab` that leaves the page fails its step.** Past a page's last field a
  `Tab` takes the focus out of the page, as in any browser. A `press` or a
  `type` now fails there with `` `Tab` left the page `` and types nothing
  more (spec §10.5).
- **A PDF from a Firefox persona is on real paper (F340).** Its pages were
  as large as the persona's screen (1440 by 810 points for 1920 by 1080).
  They are now the paper a new Firefox prints on with "Save to PDF": US
  Letter where the persona claims Windows or macOS, whatever its country,
  and US Letter or A4 by the country of its locale where it claims Linux.
  `pdf.format` (`a4` by default), `pdf.landscape` and `pdf.print_background`
  have no effect on it, and `capture_notes` says `options_ignored` where one
  of them asked for something else. A page's styles for print see the
  paper's width.

- **Times are written with the digits they need (D65).** A time in an
  answer, a webhook or an extracted page that ended in zeros after the point
  loses them: `…:45.1Z` where it was `…:45.100Z`. So the number of digits
  after the point varies, from none to nine. All are RFC 3339, but for a
  page's own `published_at` and `modified_at` where the page names no zone:
  read a time with a parser of dates, and never compare or sort it as text.
  The last moment Kage can say is 9999-12-30T22:00:00Z, and a year before 0
  has six digits (`-004713-11-25T00:00:00Z`).

- **A comment behind an entry of a proxy list is refused (F509).** In the line
  form `host:port:user:pass # vienna` had the password `pass # vienna`, which
  the proxy then refused. Kage does not start on such a list now, and a running
  server keeps the last good one. Give the comment a line of its own. A
  password with a space right before a `#` goes into the YAML form, in quotes;
  any other `#` in a password is read as before. This holds for a list at a URL
  too, which has the line form only.
- **Disabling an API key stops its jobs (F519).** `kage key revoke` and
  `DELETE /v1/admin/keys/{id}` only kept the key from authenticating: a job
  of it that was running read on to its end, for hours, and a paused or
  queued one stayed open until its turn came. A running job is stopped now
  as by a cancel, within a third of `jobs.lease`: a page under way is
  finished, a flow stops at its step, and the job ends `cancelled`, a crawl
  with `crawl.ended: failed`. One that is paused or queued ends at once,
  `failed`, or `partial` where it had read a page. Each says `error:
  key_disabled`. **What you may have to change:** let a key's jobs end
  before you disable it, or send that work with another key, if you want the
  pages.
- **Header names are taken as written, and a batch's defaults hold no
  credential (F513).** A header name with a space, a tab or a line break
  around it is refused with `header_invalid`, and `Cookie` or
  `Authorization` in a job's `defaults.headers` with `header_denied`. Both
  could leave a credential in the database.
- **`http.connect_timeout` must be longer than `forwarder.connect_timeout`
  (F517).** Its default is 25 s now, it was 15 s. A configuration that has
  it otherwise is refused at start and by `kage config check`. One copied
  from the example file of an earlier release has `connect_timeout: 15s`
  under `http`: remove the line or set it to `25s`.
- **A flow's step waits until its element can be used, and fails where it
  did nothing (F526 to F529, F544, F545, F555).** Some of these said `ok`
  before though the page had been given nothing. Look at the flows that
  relied on it:
  - a `click`, `hover`, `type` or `select` waits until its element shows and
    nothing lies over it, for as long as the step has time (30 s unless
    said), and then fails with the reason. Close a banner with a step of its
    own, and give a selector that matches the visible element. A `hover` also
    takes a picture that its own card draws something over;
  - a `click`, `type` or `select` on a disabled control waits as well, then
    fails with `#go is disabled`;
  - a `select` fails for an option that is disabled or hidden, and where the
    select has another option afterwards;
  - a `type` fails with `#go takes no text` where nothing takes a text after
    the click: a read-only field, a button, a place that is no field.
    Nothing is typed then;
  - a `type` into a date's or a time's field fails where the field does not
    hold it afterwards. Give the text in the order of the persona's country,
    without the signs between: `24122026` in Germany, `12242026` in the
    United States;
  - a `press` waits until the page shows something and fails where it never
    does, as a page whose stylesheet does not come. Give the step a longer
    `timeout_ms` for a slow page.
- **A flow's `type` replaces the text a field holds (F529).** It added to it
  before, where the click had put the caret; with `human: false` it always
  replaced. An empty `text` empties the field. To add to a text, send the
  whole of it. A page that does not let the old text be selected fails the
  step, which has typed nothing then.
- **A flow stays at a tab its page opened for 0.7 to 2 s before it goes
  back, whatever the tab shows (F533).** It went back at once from one whose
  site had answered. A step that opens a tab takes that much longer: give
  one with a short `timeout_ms` more time. Several tabs that open together
  are one look.
- **A Firefox persona with a Mac uses Command for the browser's shortcuts
  (F529, F564).** The hand selects all with Cmd+A and prints with Cmd+P. A
  flow's own `press` of `Control+A` or the like (`human: false`) is no
  shortcut of the browser there: send `ControlOrMeta+A`, which is Command
  for such a persona and Ctrl for every other.
- **`kage proxy list --sync` refuses under `egress.mode: direct` (F568).**
  The pool is idle there, and the command synced it all the same. Without
  `--sync` it lists what is stored, as before.
- **A purge leaves a job that has not ended as it is (F605).** `POST
  /v1/admin/purge` took the results of a job that was still running. Cancel
  the job first, and purge once it has ended. Two purges of one key at the
  same moment are both answered; one could be a `500`.
- **A `pacing` that names neither a `profile` nor a `custom` is refused
  (F617).** `"pacing": {}` was ignored and is `422 invalid_pacing` now.
  Leave `pacing` out for the policy's own.
- **Two settings are held against each other at the start.** Kage does not
  start, and `kage config check` says why, where
  - `jobs.idempotency_ttl` is longer than `jobs.retention_days` (F594): a
    key went with its job after that time anyway. The defaults are 1 day and
    14 days;
  - `sessions.idle_ttl` is shorter than `jobs.lease` (F607): a session could
    end under its own job. The defaults are 10 minutes and 1 minute.
- **`kage serve` does not start with a configuration that `kage config
  check` refuses (F678):** an `engines.<engine>.browser_major` without a
  profile in this build, or a `selftest.http.echo_ca_file` that cannot be
  read. An unknown `proxies.health.profile` is refused before the database
  is opened, and the message names the key. Run `kage config check` before
  the upgrade.
- **`kage selftest browser --proxy` with a page unread is `inconclusive` and
  exits 1 (F676),** as a persona's self-test is, unless a page it read
  failed hard. It said `passed` and exited 0.
- **Whoever builds from source runs two commands once.** `just
  setup-camoufox` on every machine and in every development container that
  has the build at `/opt/camoufox`: the engine refuses the released archive
  and answers `browser_launch_failed` (F282). It changes an installed build
  in place and downloads nothing again. And `just patched-crates` in place
  of `just boringssl`, before any `cargo` command of your own (F493).
- **A `POST` is sent once (F628).** One without `max_retries` was repeated
  as a `GET` is, by the site's policy: after a timeout, a server error or a
  block, though the first may have arrived. It has one attempt now, at
  levels 0 and 1, in `POST /v1/fetch`, in a batch and in a fetch that goes
  on as a job. Where a `GET` would have been tried again the result's
  `reason` is the new `post_not_repeated`; the attempt keeps the reason that
  stopped it. This holds for one whose server died as well, and none is sent
  while the database is away. Give `max_retries` where a `POST` may be
  repeated, in the request or in the `defaults` of a batch (D66).
- **More that a caller may have to change is under "Changed" below:** a
  redirect to another origin leaves most of a caller's headers behind
  (F307); a script's request from an `https` page to plain `http` is refused
  with `mixed_content` (F32); a synchronous fetch that no persona may read
  for in time ends at once with `no_persona` (F285); a crawl that expired is
  `failed` or `partial`, not `succeeded` (F360); and Kage does not start
  with a declared proxy that has a user name and no password, or a host with
  an `@` in it, with more than 1000 entries in `domains.yaml` whose
  `consent` differs from what holds around them, or with an IPv6 address in
  `forwarder.advertise` (F377).

### Added

- **The log warns when a sidecar runs another browser major than
  `engines.<engine>.browser_major` names**, with the engine and both majors.
  It says so within a sweep and once per change; before, the first persona
  opened there was the first to say it. Nothing is refused for it.
- **A crawl can name its sitemaps**: `sitemaps`, addresses on the sites of
  its seeds, at most `crawl.max_sitemaps` of one site, read before the first
  page with or without `use_sitemaps`. Each is refused as a seed is.
- **A crawl's `deny` holds for its sitemaps too**: Kage asks for no sitemap
  a pattern matches, and takes none that redirects to such an address.
- **A sitemap's name is checked like a page's (F490)** under
  `security.resolve_on_host`: just before the crawl asks for it.
- **`kage job end-flows [--dry-run] [--json]` (F388).** For a restored
  backup, before the server starts: it ends every open flow that can click or
  type, with the reason `backup_restored`, and says which. The backup does not
  know what they did after it was taken.
- **The reason `flow_not_permitted` (F388).** An attempt whose flow did not
  click because Kage could not write that down in 10 s. It is tried again.
- **A page's script can ask another origin at level 1 (F32).** A `fetch` or
  `xhr` that a browser would preflight is preceded by that preflight, as a
  Firefox persona's browser sends it, and takes the headers a script may
  set (`X-Requested-With`, `X-CSRF-Token`, a JSON `Content-Type`, a
  `Range`), each where the browser puts it. A site that does not permit the
  request ends it `provider_error` with the new reason `cors_refused`, not
  tried again. `preflight_required` and `header_not_placeable` remain for
  Chrome personas and for what no capture settles. A caller's
  `Authorization` stays level 0's.
- **A restart no longer empties the http path's asset cache (F26).** With
  `http.fetch_subresources` on, what a persona remembers of a site's
  stylesheets, scripts and icon (their validators and how long they stay
  fresh, never a body) is stored in the new table `http_assets` and read
  back after a restart. It is one persona's alone, at most 4096 assets and
  2 MiB of text, and deleted when the persona retires. No header of a request is stored, only a keyed digest of those
  a response varies by. Level 0 keeps nothing there, and when the
  database does not answer, a page whose assets are wanted waits for this
  cache 2 s at most before it and as long after it. `kage cookies
  clear` deletes the remembered assets of the same scope and says how many
  (`assets_deleted`).
- **`GET /v1/jobs` and `kage job list` (F40).** A key lists its own jobs,
  newest first, 50 a page and at most 200, each as `GET /v1/jobs/{id}`
  shows it without the deliveries of its webhook; `next_cursor` leads to
  the next page, and jobs accepted meanwhile do not shift it. Another
  key's job is never in the list, not for a key with the `admin` scope
  either: `kage job list [--key <id>] [--limit <n>] [--cursor <cursor>]
  [--json]` shows the operator every key's, from the store and next to a
  running server, without a page's address or a webhook. No migration.
- **Proxy lists served at a URL (F70).** For a vendor that has a download
  link and no API: `KAGE__LIST_URL__SOURCES` (or `_FILE`;
  `KAGE_LIST_SOURCES_FILE` with the shipped compose file) names each https
  URL with the country, locale, zone and city its proxies stand for, and
  Kage reads the lists at every sync. `proxies.provider` may be `list_url`,
  which `auto` picks last. The URL is a secret and is never shown; no
  redirect is followed; a source that fails changes nothing. The list is
  fetched from the server's own address.
- **What leaves from your server's own address is one list (D60, ADR
  0023).** The documents said "nothing but webhooks" in one place and named
  more in another. Under the pool no request to a site ever does; what else
  does (webhooks, the lookup of the server's address, the proxy provider's
  API or list, reputation lookups) is in `docs/runbooks/proxies.md`, and a
  test finds a client that somebody adds beside them. Nothing else about
  egress changed.
- **`kage proxy retire` (F343, F344).** It shows the live proxies that no
  list in force names, with the personas that would end: those of a provider
  that is no longer configured, and those the provider's list lost. Nothing
  changes until you repeat it with `--confirm` and the number it showed. A
  list cut by more than half, which no sync believes, could not be brought
  into force before. `kage proxy list`, the log at start and
  `former_provider` in `GET /v1/admin/pool` say how many proxies of a
  former provider there are.
- **Proxies that allow the host by its address (F73).** An entry of a
  declared list may leave the login out: `host:port`, `host:port:::DE`
  with a country, or a YAML entry without `username` and `password`. Kage
  sends such a proxy no `Proxy-Authorization`. A user name without a
  password, or the other way round, is an error that says so.
- **A persona's admin view says which sites it stays away from (F94).**
  `GET /v1/admin/personas/{id}` has `cooldowns`: every host that refused the
  persona and to which it is not sent yet, each with its `cooling_until`.
  The list of personas is as it was.
- **A warm-up visit the sidecar refuses is no visit (F310).** It no longer
  counts as made, nor toward the site's daily count, and is tried again after
  a visit's wait, not at every sweep. Cookies a sidecar refuses when level 1
  hands them over are in the log with their number and the reason, never a name
  or a value.
- **The start and a policy reload say how many consent platforms are
  recognised (F314).** `consent_platforms` is in the log line `policies
  loaded` and in the answer of `POST /v1/admin/policies/reload`, as
  `kage config check` has it. Without `consent-dialogs.yaml` it is 0, and
  no consent dialog is answered.
- **CreepJS's "like headless" has a warning threshold per engine (F23).**
  `selftest.browser.like_headless_warn` holds the highest share, in percent,
  a self-test's `creepjs` page may print without a warning: `chromium: 40`
  and `firefox: 10` unless set. One threshold of 50 % for both saw no rise on
  a Firefox, which sits at 6 %, nor a small one on Chrome, at 38 %. The
  check weighs a quarter of what it did, so that a warning alone fails no run
  at the default `min_score`; before, one on a run of CreepJS alone did.
- **A download at levels 2 and 3 returns the file (F225).** Where the
  browser answered an address by saving a file (reason `download`), the
  result has the file: `download.file_name`, and its bytes as the `raw_body`
  artifact with `include: ["dom"]` or `["raw"]` (in `raw_body` too when it
  is text). They come from the browser's own download, so the site is asked
  once. A file longer than `max_body_bytes` is cut there, marked
  `truncated`, and its download ends; one that is not whole when the time is
  over is a `timeout`, as at level 1. Other files a page saves go on as
  before, up to 10 MB each and 40 MB together per browser. The name is the
  site's words: do not use it as a path. No file stays in the browser's
  directory after its request.
- **A result says what it lacks (F266).** `missing` lists each part
  `include` asked for that the result does not have though the site
  answered, with the reason: a flow's final PDF the browser could not print
  is `{ "what": "pdf", "reason": "print_unavailable" }`, where only the
  sidecar's log said so. Such a result is not kept in the cache, unless
  there is no document to take the part from (`no_document`).
- **A second generator for Firefox personas, off by default (F63).**
  `engines.firefox.generator: camoufox` (`KAGE_FIREFOX_GENERATOR` in
  compose, for kage and its sidecar) draws new Firefox personas from the
  model of Camoufox's own launcher: more recorded devices per screen, and a
  font list and speech voices per persona. It makes Windows personas on
  three screens; macOS ones stay with the default generator, and the start
  log says so. It is best left off until the Camoufox pin moves to a Firefox
  159 build: the build of today cannot show every window as it was recorded,
  and devices with another one are refused. A persona made again because its
  declared country or locale was corrected keeps its own generator. A device
  that fails a check is refused, never repaired. The model is fetched by
  checksum when the Firefox image is built, or by `just setup-camoufox`;
  nothing is downloaded while Kage runs. The Firefox image grows by 211 MB.
  ([ADR 0019](docs/adr/0019-the-official-launcher-as-a-second-generator.md),
  D57).

### Changed

- **A flow that only read is run again when its result was lost (F374, F388).**
  Where a server went away after such a flow was over and before its result was
  written, the flow ended `interrupted`, and nobody had what it read. It is run
  again now, as a page is. One that had acted ends, with `flow_acted`.
- **A Windows Firefox persona with a touch screen shows 5 touch points
  (F62).** About one in nine was drawn with 1 or 2, which no Windows touch
  screen reports; Firefox 156 shows a page 5 for a real one.
- **A consent dialog is answered as the site that shows it says (F313).**
  After a redirect to another site, a client redirect included, the
  `consent` of the site the visit came to counts; before, that of the site
  that was asked for did. `domains.yaml` may hold at most 1000 entries whose
  `consent` differs from what holds around them.
- **A persona's display gives a window the whole screen when it asks.** It
  does what a window manager does for a browser there, in both engines, and
  gives the window its place back afterwards. Nothing else about a window
  changes.
- **`header_not_placeable` has another title.** It spoke of a missing
  capture, which is one of its two reasons; the other is a header a script
  cannot always set. The code and `detail` are as they were.
- **A proxy that both the old and the new provider name keeps its persona
  (F343).** After a change of `proxies.provider` the same proxy (host, port
  and user name) came into the pool a second time and carried nothing. Its
  row now goes over to the new provider.
- **A level-0 redirect to another origin leaves most of a caller's headers
  behind (F307).** It took along every header but `Cookie` and
  `Authorization`, an `X-Api-Key` included. It now takes ten: `Accept`,
  `Accept-Language`, `Cache-Control`, `Content-Language`, `Content-Type`,
  `DNT`, `Pragma`, `Range`, `User-Agent` and `X-Requested-With`. Every other
  one stays behind, a `Referer` too, as at level 1 (which still takes the
  `Referer`, shortened). **What a caller may have to change:** `http` and
  `https` of one host, a host and its `www.`, and two ports are different
  origins, so a request that reaches its page over such a redirect arrives
  there without its key: ask for the final address, which the result names
  in `final_url`. A redirect back to the origin asked first has the headers
  again.
- **A level-0 crawl takes your `User-Agent` and `Accept-Language` to every
  page (F307).** Since 2.2.0 a page whose origin is no seed's was asked for
  without them. Such a page no longer gets a `Referer` that the crawl's
  `defaults` name. A level-1 crawl is as it was.
- **A script on an `https` page cannot ask plain `http` at level 1 (F32).**
  Firefox sends no such `fetch` or `xhr` and upgrades none. The request is
  refused with the new code `mixed_content`, whether or not it needs a
  preflight: one that does was `preflight_required`, one that does not went
  out. A redirect that leads there ends the fetch `provider_error`,
  `cors_refused`. A navigation is still followed from `https` to `http`.
- **Half a login in a declared list is refused in every form.** A user name
  with an empty password (`host:port:user:`, or `password: ""` in YAML) was
  taken, and the proxy then refused every request; it is an error at load
  now. A login whose password really is empty can no longer be listed. A
  host with an `@` in it is refused as well: what stands before it is a
  credential, and hosts are shown and logged.
- **A synchronous fetch that nobody may read for in time is refused at once
  (F285).** When every persona that may take a `POST /v1/fetch` cools on the
  site or has reached its daily cap there until after
  `scheduler.sync_wall_time` (180 s), the answer is `provider_error`,
  `no_persona`, with `retry_at`, the moment the first of them may read
  again. No page is asked of the site, and the fetch counts as a page of
  the key's day as before. Until now it waited the whole 180 s and was then
  carried on as a job (`202`), as a fetch that was blocked once still is
  while it waits for its retry. **Send work that may wait that long as a
  job:** the pages of a job, a batch or a crawl wait as they did.
- **A crawl that expires with pages left to read no longer ends `succeeded`
  (F360).** When its deadline (`jobs.max_age`) came before it was through
  and none of its items had failed, it did, also with no page read at all,
  and its webhook said `job.completed`. It now ends `failed` when no page of
  it succeeded, with `job.failed`, and `partial` when one did. The job's
  `error` says `expired: waiting` in both cases; `crawl.ended` says
  `expired` as before. A crawl that ends for another reason of its own (its
  key was disabled while no server worked it, or it cannot be taken up
  again) is `partial` as well, not `succeeded`, when all it read had
  succeeded. Any other crawl, one that was cancelled included, ends as
  before.
- **Level 1 resumes TLS sessions as often as Firefox behind an HTTP proxy.**
  Like Firefox there, it takes two of a site's session tickets for each
  connection and offers the second, and it keeps ten for a host. How often a
  connection resumes depends on how many tickets the site gives; one that
  does not resume needs a full handshake, which takes slightly longer
  (ADR 0017).
- **A sidecar's log names an address by its origin only.** So do Kage's own
  lines about an address a site sent. It holds at every level and for every
  part of a line, an error's message and stack included. For a line written
  inside a fetch, its `trace_id` leads to Kage's lines, which name the request;
  the address asked for is in the store. What a caller is answered is as it was.
- **An error nobody caught ends a sidecar with a line of its log.** It has the
  shape of every other line, the level `FATAL` and the error under
  `fields.error`, on standard error. The exit code is 1, as before. A sidecar
  that cannot start says why in such a line too, no longer in a plain
  sentence (`sidecar failed to start: …`).
- **A panic in Kage is one line of its log.** An `ERROR` line in the shape of
  every other says where it happened (`file`, `line`, `thread`) and how long
  its text was (`payload_bytes`), not the text. It took several plain lines on
  standard error before, and `RUST_BACKTRACE` adds no backtrace to it now.
  What a panic ends is as it was.

- **`jiff` carries every timestamp, in place of `chrono` (D65, ADR 0028).**
  `chrono` and `chrono-tz` are unmaintained. The time zones stay compiled in
  and do not depend on the image or the host.

### Fixed

- **A list file that is empty is a declared list without a proxy (F508).** It
  counted as no list: a server that started on it never read it again, even
  once it was filled, and the commands said that there is no provider. The
  start and `kage config check` warn of it now, nothing is retired on its word,
  and the next sync reads it again. It also comes before `list_url` now, as a
  filled one does. An empty `KAGE__PROXIES__STATIC_LIST` is still not set.
- **A byte order mark or a comment above a declared list changes nothing
  (F509).** With the mark, which some editors write, the first proxy of the line
  form became another one, and the real one was retired with its persona after
  three syncs. The YAML form was refused with a mark, a comment or `---` above
  `proxies:`.
- **Personas end with their proxies where no provider is left (F510).** With
  every proxy retired and none configured, the server did not look after
  personas: they stayed active and their profiles were kept. It ends them and
  deletes the profiles after `personas.retention_days`, as it does otherwise.
- **The refusal of a setting no longer repeats its value (F511).** Where a
  space was missing after a key in `kage.yaml`, the text in the message, and so
  in the log, could hold a secret. A refusal of the configuration or of a
  policy file names the key and says what kind of value was found and expected:
  `webshare: found a text, expected a section`. An entry of a list is named by
  its place.
- **A section of `kage.yaml` that is none is always refused (F511).** Where a
  variable set one of its keys, what the file held there was dropped without a
  word.
- **A body that is too large to be read is named (F266, F464).** 2.2.1 leaves
  such a raw body out. `missing` lists it now as `not_kept`, as it does one
  the browser no longer held, or as `timeout` where it did not come in time,
  and the result is not kept in the cache. In Firefox and in Chrome.
- **A page whose PDF had to wait before its print is kept, too (F463).** Where
  the print then waited in vain for an image and had less than 10 s left for
  it, the visit failed. It comes without its PDF now, and `capture_notes`
  says why.
- **Personas in western and central Canada keep the right hours (F495).** The
  time zones were those of 2025. Canada has kept summer time there since
  November 2026, so such a persona woke, slept and began its day an hour off.
  Morocco, Cuba and Moldova are up to date with it too.
- **The first page of a new Chrome hears the keys without a click (F64).** The
  browser's address bar kept them, so a flow whose first step at its page was
  `press` pressed the key there. The first page is a fresh tab now, as every
  later one was, and as in Firefox.
- **A form filled a second time in Chrome gets each text in its own field
  (F512).** Chrome kept what a persona had typed into a form, and its list of
  those entries opened over the field below: it took the click meant for that
  field and filled in the earlier entry, another caller's among them. The next
  text went on in the field above, and the step said `ok`. Chrome keeps and
  offers no entries now.
- **A popup in Chrome has the size and the place its page asks for (F506).** It
  opened as large as the whole browser, and the page could not move it.
- **Level 1 asks for a page's stylesheets and scripts as Firefox does (F489).**
  Every one of them was asked for in the same way. A module and an element
  with `crossorigin` make a request of CORS now, `Priority` follows what the
  markup says, a `modulepreload` is asked for too, and a stylesheet for print
  comes after the others. It concerns `http.fetch_subresources` only, which is
  off by default.
- **The request of a sitemap ends in three rarer cases, too (F494).** It stayed
  open in the database where the server was killed during the file's first
  fetch, where the crawl was ended as a whole while the file waited (its key was
  disabled, it lost its workers, or it could not be taken up), and where the
  fetch failed inside Kage. It ends as `provider_error` now, with `interrupted`,
  the crawl's reason or `internal`.
- **A request stays open for good in two cases fewer (F497, F498).** A worker
  that stalled and lost its job could begin a request after the next worker had
  ended the open ones; it begins none now, and does not ask the site. And a
  result and the end of its request are one write, which a kill cannot part.
- **The request of a page a flow captured does not stay open (F501).** It did
  where the server was killed before the page's result was written.
- **A crawl that fails as a whole shows no sitemap as `waiting` (F499).** Those
  it never read are `not_read`, as in a crawl that is cancelled.
- **A crawl that could not go on says so (F502).** Its `crawl.ended` stayed
  null after the job had ended. It is `failed` now, a new value of the
  field, and the job's `error` says why: its key was disabled, for example
  (F519, F608).
- **A sitemap that waited and was then cut by a kill counts as two pages
  (F500).** It was asked for twice and counted once.
- **The request of a sitemap that the server's stop cut off ends (F492).** The
  file is asked for again with a new request, and the old one stayed open in
  the database for good. It ends as `provider_error` with the reason
  `interrupted` now, before the site is asked again. The persona that asked for
  the file is not counted as a reader of a site it was redirected to.
- **Level 1 gives each HTTP/2 request the weight Firefox gives it (F493).**
  Every request of a connection had the weight of a navigation. This needs a
  patch of the HTTP/2 library, which a build outside `just` has to derive
  first with `scripts/http2-source.sh`. `just boringssl` is now
  `just patched-crates` and derives both patched crates.
- **The request of a sitemap that waited ends with it (F491).** Where nobody
  asked for the file any more (its address was refused by then, no scout was
  left, or the crawl was cancelled or expired), the request stayed open in the
  database for good.
- **A page that failed for good is not asked for again after a restart
  (F455).** Where the server went away between such an attempt and its result,
  the next one asked the site once more. It ends with what that attempt came
  to now, as a flow does. A page that was read is still asked for again, since
  nobody has what it read.
- **A page a browser was led to is counted once for its attempt (F396).** It
  could count twice against the persona's day at that site where a worker
  that had lost its job counted it late, and not at all where another page of
  the site was read before anybody counted it.
- **`kage proxy health` probes as the persona behind the proxy (F488).** It
  always used `proxies.health.profile`, so the echo saw another browser from
  a persona's address than it does from the server's probes. That profile is
  now used only where no persona lives, or one without an http path (every
  Chrome 155); the command says for how many of those, and in the JSON each
  result has `probed_as`.
- **A page a browser captured, or a flow, that is too large to read ends with
  the reason `answer_too_large` after one attempt, no longer `sidecar_error`
  after three (F304).** Kage reads at most 128 MiB of what a browser captured in
  one fetch or one flow. More was taken for a failure of the sidecar: two more
  personas asked the site for all of it again, and a flow clicked and sent its
  forms three times. The outcome stays `provider_error`. The page counts in the
  persona's day; the persona has no cooldown for it and the site no breaker.
  `docs/runbooks/api.md` says what counts towards the limit and what to ask for
  less of.
- **A flow whose tab closed is not run a second time (F336).** In Firefox a
  page can close the tab a flow runs in. Where every step had succeeded by
  then, the flow ran again, clicks and forms included; where a step was cut
  short, it ended as that step's failure, mostly with "no element matched
  within" a time that had not passed. Both end `provider_error` with the new
  reason `tab_closed`, not tried again and not booked to the site. Where the
  whole browser ended, the flow is tried again (`browser_ended`) only if it
  had not yet clicked, typed or done anything else on a page; else it ends
  (`flow_acted`, F388). The step says what went, and one whose renderer
  crashed says that.
- **A flow closes Firefox's window to choose a file in (F292).** A click
  that opened it left it there: the flow's later clicks and text did not
  reach the page, though the steps said `ok`, nor the next page in the same
  tab. After a short look the persona now presses Escape and goes on in the
  page, which hears `cancel` as of a person. No file is chosen. A step
  fails where the window does not go, or where its time ends before that.
- **A visit closes that window too (F443).** Where the click on a link
  opened it in Firefox, it stayed over the page the link leads to: the
  answer to a consent dialog there, the wheel and the click on the next
  link were lost. It is closed in the same way. A visit goes on where the
  window does not go.
- **A page that opens an app's link before it has loaded no longer runs into the
  timeout (F290).** No browser fires `load` on a page that sends the tab to
  `tel:`, `zoommtg:` and the like before that event, so the attempt waited for
  it until its time was over, with the page there and its status 200. It counts
  as loaded now 3 s after the browser stopped loading it (Chrome) or has loaded
  all of it (Firefox), with `load_ms` `null`. Where the page goes on to a web
  page within these 3 s, that one is the result, as before; where it does so
  later, the result is now the page that opened the app. A site sees no
  difference. In Chrome an image that takes longer may be missing. Still ended
  by the timeout: a page that goes to the app by a redirect, and one in Firefox
  that keeps asking for something or that a service worker serves.
- **A flow's step no longer says `ok` for input that Chrome kept from the page
  (F413).** After a link to an app (`tel:`, `zoommtg:`) Chrome asks over the
  page whether to open it. No later click, key, pointer or wheel reached the
  tab, nor the page a `goto` brought there, and every step said `ok`. Such a
  step fails now and says that the question may be in the way; the click on the
  link itself is `ok`. What comes after such a link goes into a flow of its own,
  which gets a fresh tab. Only a flow whose page, or a frame in it (F474),
  opened such a link is checked, and a site sees no difference.
- **A flow that ran is not run a second time when the server stops while
  what it came to is written down (F374).** Its steps were ended one by one,
  the first of them without the flow's request: a server that stopped, or a
  database that failed, before the last one was written had the next claim
  run the whole flow again, clicks and forms included. They end in one write
  now, and the attempt is written before them.
- **A job does not end without its webhook event (F364).** The job's end was
  written first and the `job.completed` or `job.failed` it owes after it: a
  server that stopped between the two, or a second write that failed, left an
  ended job whose receiver was never told. Both are one transaction now. While
  the event cannot be stored the job has not ended, and its next claims try
  again to end and report it. A flow that failed as a whole keeps the error it
  failed for when its end has to be tried again.
- **An answer that shows a job before its end no longer lists the event of
  that end (F404).** A job that ended while `GET /v1/jobs/{id}` was answered
  could be shown as `running` or `paused` with its `job.completed` already
  delivered. Nor does such an answer say in `crawl.ended` why a crawl stopped
  reading before the crawl's job has ended (F419).
- **A flow's request does not stay open for good when the store fails as it
  is ended (F383).** A flow that was cancelled, expired or could not be run
  ended without its request when that request could not be read or ended:
  whoever asked for its result was told `running` for ever, and of a read
  that failed nothing was logged. While the database cannot do it, a job that
  is over (cancelled, expired, its key disabled) is not ended, and its next
  claim ends both. When the database refuses it for what it is, or the flow
  ran and failed, the flow is not tried again for it: it ends without its
  request, and the log says so as an error.
- **Nor does the request of an item of a batch or a crawl (F391).** Such an
  item ended although its request could not be read or ended. The rule is that
  of a flow now (F383): while the database cannot do it, a job that is over is
  not ended until its next claim, and the pages under way are finished first;
  otherwise the item ends without its request, and the log has an error.
- **The request of a crawl's page that failed inside Kage ends with it
  (F394).** Its item was `failed` and `GET /v1/results/{id}` answered from it,
  but the request itself stayed open for good. A batch ended it already.
- **A write that the database cuts no longer cuts the other pages of its job
  (F416).** When one write of a batch or a crawl failed, the job was given
  back at once and its pages under way were dropped, though their sites may
  have been asked: the job asked them again when it went on. They are finished
  first now, and recorded when the database takes it by then. A crawl that
  goes on, and ends an item then whose page it had recorded, writes the item's
  `crawl` too.
- **An item whose page was read ends by its result, whatever ends its job
  (F393).** When the result was stored and the item could not be written with
  it, and the job was then cancelled, expired or had its key disabled, the
  item ended as `cancelled` or `expired` although `GET /v1/results/{id}` said
  `ok`. A crawl that is cancelled or expires keeps the page and the links on
  it, and the steps of a flow are `interrupted`, as after a restart. Nor is a
  crawl's page that was answered with an error, `404` for one, `interrupted`
  any more when its item is written at a later claim, and the links of such
  an error page are not followed then. And an item that was only just begun as
  its batch was cancelled, and whose end the database cut, ends `cancelled`
  with its job, not `failed`.
- **An item that expires says what it waited for, however often its job has
  to be ended (F397).** When the database failed as an expired job was ended,
  or the job was claimed some time after its deadline, an item could say
  `expired: waiting` instead of the reason it or its site was held for.
- **A cancel that is sent again does not wait for the job's end to be
  written (F406).** While a job's end was held up in the database, a second
  cancel waited with it and was then answered `500 internal`. A job that is
  cancelled already, or has ended, is answered as it stands. And a cancel,
  or the read of a job, of its items or of a result, that the database
  cannot answer now is `503 unavailable` instead of `500 internal`: sending
  it again later does what it asks. So is every other `GET` under `/v1`: the
  list of jobs, an artifact, a session, a site's policy and the admin
  endpoints that only read (F420).
- **A flow whose key was disabled counts no page twice when its request
  cannot be ended (F384).** The request was then ended as if it were the page
  of the flow's first step, and a site that another step names was counted
  once more for the persona.
- **The last item of a flow that was ended early names the flow's request
  (F385).** A flow that was cancelled, expired or failed in its first run
  named its request in none of its items, and one that was taken up again
  named it in its first. It is the last item now, as in a flow that ran.
- **A page a redirect led to is counted once when two workers take its
  request up at the same moment (F386).** Each looked first whether it was
  counted and counted it afterwards. Both are one step now.
- **A database that stops answering no longer holds level 1 up without end
  (F359).** The wait for a connection was bounded
  (`database.connect_timeout`), a statement already sent was not: a
  persona's cookie jar could be waited for without end, and every other
  persona's client with it. Loading a jar and saving one now have 10 s
  each. An attempt whose jar the database could not give is not made and
  comes again (`store_unavailable`), up to three times, as the specification
  said; it ended `http_client` and cost a retry. A jar that was not saved, or whose save
  was cancelled, is saved after the next fetch.
- **A locked table no longer takes every connection of the pool (F365).** A
  query that was given up kept its connection until Postgres answered, so
  with one table locked a few of them left all of Kage waiting. Postgres now
  ends a statement after 30 s, and whoever still waits for it is told that
  the database is out of reach: a job's item waits, a request fails. What
  is written of a site's answer, and what a job writes while its pages are
  read, may wait 10 minutes, so that a short lock does not have a page
  asked for twice.
  Migrations are never cut, nor is work whose size nothing bounds (the
  deletion of old jobs and requests, purges, `kage cookies clear`, the end
  of a job's items), which only gives up a wait for a lock.
  `?options[statement_timeout]=2min` in `database.url` sets another
  limit; there is no new key. Clients of level 1 that waited for their turn
  behind slow answers no longer fail when the database then refuses another
  one at once.
- **A long lock on one table no longer has other pages asked for again
  (F408).** With such a lock the writes of what sites had answered held every
  connection of the pool, and those that found none within
  `database.connect_timeout` failed, as did the renewals of the jobs' leases
  and whatever else needed the database. These writes now hold at most seven
  of ten connections and never the last two, and what only records a page at
  most four, so that such a lock holds up neither the personas of other pages
  nor the `202` of `POST /v1/fetch`. The others wait their turn, however long,
  and the log says when that begins and ends. The renewals go one at a time
  and give up after a sixtieth of `jobs.lease` behind a lock (2 s at most), to
  be made again a little later: a cancel may be seen that much later, also of
  another job when the writes of many wait. With `database.max_connections` of
  1 or 2 there are not two to leave free: one connection is for these writes.
- **A persona no longer waits for the record of its flow (F398).** With
  `attempts` locked, the write of a finished flow was tried up to four times
  of 10 minutes each, and its persona did nothing else meanwhile. It is free
  after the first try now, as soon as what the flow says of it is stored (a
  cooldown, the pages of other sites), so that its next visit goes by that.
  That is tried again for 40 s of its own when the database goes away just
  then, and a wall's cooldown is no longer lost so easily (F432). A flow
  no longer loses its result when only that could not be stored (F435).
  A flow is run a second time no sooner than before.
- **A job whose runner panicked is taken up again (F427).** Its lease was
  renewed on and on, and the job stood still until the server restarted. It
  is claimed again once the lease (`jobs.lease`) is over now, and goes on
  where it stood.
- **A job that loses its worker again and again is ended (F434).** A page that
  took the server or its job's worker down was asked for again after every
  restart, for up to seven days. After five lost workers in a row with no item
  ended in between, what is left of the job fails with `worker_lost`, and its
  webhook goes out. Any item that ends starts the count anew, so a large batch
  with such a page can take many restarts: the log names the job each time,
  and it can be cancelled. A page that only panicked inside Kage was asked for
  every half minute too; it fails with `internal` after one try now, and its
  job goes on (F456). Jobs given back
  by a stop or a wait do not count. Jobs that were running beside the one that
  took the server down do, and after four in a row each is worked apart from
  the others, so that only the one at fault is ended (F449).
- **A job that cannot be read takes no other with it (F466).** One row a later
  version wrote, or that was changed by hand, failed the whole claim, and the
  jobs claimed with it stood still for a lease and counted a lost worker. They
  are worked now, and the log names the row.
- **A crawl's sitemap that has to wait is counted once (F468).** Each try of
  one whose site was paused, or whose scout was busy, was charged to the key's
  pages of the day, though the site was asked once.
- **A long lock on `jobs` no longer has a job worked twice (F407).** When the
  lock lasted longer than `jobs.lease`, the server could claim a job again
  that it was still working, and ask for the pages under way twice. A
  server now leaves the jobs it works out of its claims.
- **A database that is away costs no retry before the site is asked
  (F366).** When it could not say which proxy a persona has, the attempt
  ended `persona_error`, a failure of the request. It is now
  `store_unavailable` at every level that has a persona, as it is for the
  persona's cookies: not made, and tried again up to three times.
- **Old results are deleted without reading the whole cache for each
  (F381).** With half a million cache entries, deleting 500 requests took
  about 10 s and now takes 0.03 s.
- **A level-0 request keeps its `Content-Type` over a `303` (F358).** Only a
  `POST` that a redirect turns into a `GET` leaves the headers of its body
  behind, as at level 1, and then all four: `Content-Encoding`,
  `Content-Language` and `Content-Location` used to go along.
- **A page too tall for one picture is kept (F333).** A full-page screenshot
  of a page over 32,767 pixels failed the whole visit on Firefox and closed
  the persona's browser. The page now comes back whole with a picture of its
  first part, and the result's new `capture_notes` says so, for a flow's
  steps too. It also says why the last page of a flow has no PDF.
- **A screenshot of Firefox shows the page as it is, a blinking text cursor
  included (F354).** Kage changes nothing in the page for a picture, its
  fields included, for the viewport, a full page and a flow alike.
- **A page whose print loads an image of its own gets its PDF from Firefox
  (F345).** Where that image took some hundred milliseconds the visit
  failed. The PDF now waits for it, up to 16 s; where the image never comes
  the page is kept without its PDF, and `capture_notes` says why.
- **A PDF from Firefox is the page's own, or there is none (F445).** Where
  the page's print waited for an image, the file of a frame that had
  written itself anew and printed itself could be handed over as the
  page's. The pinned browser now gives a print of its shortcut, which only
  Kage presses, a file of its own name, which no page can learn or write
  into. So most of what had to be refused, because a file could have been
  another's, now comes with its PDF: a page or a frame that writes itself
  anew (F405), that prints itself just after the keys or has a frame do so,
  a flow whose page opened a window of its own size, and a crawl's page
  after one that did not answer. No tab is closed and no process ended for
  a PDF any more, so that a site's service worker lives as long as in any
  Firefox. A page that keeps `Ctrl+P` for itself has no PDF, whatever it
  prints.
- **A former provider's proxy is no longer the new provider's business
  (F343).** After a change of `proxies.provider` the new provider was asked
  to replace addresses it does not have, and a replacement the former one
  was still working on held up every other for good.
- **A script's request at level 1 is Firefox's in more points (F32).**
  `Connection` on HTTP/1.1 and an XHR's `Referer` go where the browser
  puts them; so do all headers after a redirect; a chain that left the
  page's origin carries no cookies when it comes back; and a redirect that
  does not let the page follow ends the fetch (`cors_refused`). A `GET`
  keeps its `Content-Type` after a `303`. A request after a redirect of
  its own origin no longer opens a second HTTP/1.1 connection now and then.
- **The http path asks for a cached asset when Firefox would.** Captured
  from the pinned Camoufox: `immutable` no longer keeps an asset for a
  year whatever its `max-age`; without an expiry the limit is a week, not
  a day; the time a response had already spent in caches (`Date`, `Age`)
  counts; a `304` renews what it names and never replaces the `ETag`; and
  `Vary` is honoured, by comparing what was sent then with what would be
  sent now, cookies included. An asset that answered `410` is not asked
  for again for as long as that answer says, or at all when it does not
  say; any other answer but a `200` and a `304` ends what was remembered.
  An asset behind a redirect is remembered
  under its own address, no longer under the one that led there.
- **Level 1's GREASE `encrypted_client_hello` is as long as Firefox's on
  every connection (F299).** Kage's patch to BoringSSL wrote 240 bytes
  always. Firefox computes the length: it sends more when it resumes a
  session or the host name has 108 bytes or more, and less for a long IPv6
  address. The patch now computes it as the pinned Firefox does (ADR 0022).
  The tree that BoringSSL is built from has a new path: run
  `scripts/boringssl-source.sh`, as every `just` recipe does. The
  fingerprint echo reports the length of an offered session as
  `tls.pre_shared_key_len`.
- **The observability profile starts on a busy machine.** Grafana's first
  start makes its database in some 700 steps, which took 71 s on a machine
  with a loaded disk, and its health check gave up after 80 s. It now has
  three minutes; on a quiet machine nothing takes longer than before.
- **The issue form for a proxy provider is valid (F78).** One of its answers
  was an unquoted `No`, which GitHub reads as a boolean and refuses. A test
  now holds every issue form to GitHub's rules.
- **A page of a job's items is one query (F40).** `GET
  /v1/jobs/{id}/items` read each item's result with three queries of its
  own, 600 for a page of 200; the items now come with their results in
  one. The answer is the same.
- **A key at its limit of jobs is refused at once, and holds up no other
  key (F230).** `POST /v1/jobs` planned the whole job, looking up every
  host it names, before it looked at `jobs.max_open_per_key` and
  `jobs.max_queued_items_per_key`, and stored the jobs of all keys one
  after another. It looks at the limits first now, and a job waits only
  for its own key's. The limits hold as before when jobs arrive at once.
  A job that is wrong and also over a limit is now answered `429
  jobs_limited` instead of what is wrong with it.
- **A job's retry waits no longer than it has to (F268, F289).** A retry
  that waits for its visitor's visit to end is asked again when that
  visitor's proxy fails, on whatever site of the job, as when the site
  blocks it. A retry goes on while
  its key's daily page budget is spent: its page was counted when it was
  first sent. A page that stopped at a redirect to a site its persona
  scouts (`redirect_scout`) waits by itself, and no longer holds the
  site's other pages of the job. It never goes to that persona again;
  before, it could after a later attempt of somebody else's had failed.
- **An item says what it waited for itself (F268).** `expired: <reason>`
  named what one wait of the job was for, whatever the item waited for. The
  reason is now stored with each item and survives a restart.
- **`kage_attempts_total` counts an attempt whose record was refused
  (F268)**, as that of a server whose job another had taken over.
- **A site's scout that was led to one of its pages gives the role up in
  a flow too, and after a restart (F317).** A flow's redirect or click
  left the persona the site's scout, and so did a server that went away
  right after the attempt.
- **A batch, a crawl or a flow that is being worked ends at its deadline
  (F320).** One whose pages waited for a persona at that moment noticed it
  only once one of them came back, up to five minutes later.
- **A job that nobody works ends at its deadline too (F321).** One that was
  queued behind `jobs.max_running`, or paused, ended only when a running
  job left its place. It is now taken up to be ended whatever the running
  jobs do, as a cancelled job is.
- **A fetch carried on as a job ends at the job's deadline (F322).** One
  that waited for its persona then ended up to five minutes late, which
  showed with a `jobs.max_age` of a few minutes. A page that is being read
  is finished.
- **A flow whose key was disabled while the server was away counts no page
  twice (F323).** A page of a second site that one of its steps names was
  counted a second time against the persona's day there.
- **A fetch no longer reads every waiting item of its key's jobs (F316).**
  For its advisory a fetch above level 0 read them all, whatever their site:
  27 ms with 100 000 of them, 52 ms when all were on the fetch's own site.
  It now reads those of its own site from an index: 0.3 ms and 4 ms.
- **A fetch no longer counts the items of its key's open crawls (F363).**
  For its advisory a fetch above level 0 counted them all: 6 ms with
  100 000 of them. It takes the number from the crawl's own count: 0.2 ms.
- **A job that is late or cancelled is not tried again without a pause after
  a failure inside Kage (F362).** With a free place, such a job was taken up
  again at once each time, and logged an error each time. It now waits its
  30 seconds, as any other job does.
- **One cookie with a very long name no longer keeps a whole jar from being
  saved (F319).** Postgres refuses an index entry of more than 2704 bytes,
  and a cookie's name alone may have 4096. A cookie whose domain, path and
  name have more than 2600 bytes together now stays in memory only, and the
  others are saved.
- **A plain exit that is given a country no longer reads, as a person, a
  site it served at level 0 (F74).** The entry of a declared list without
  a country is a plain exit; given a country later, its proxy carries a
  persona, and a site could see one address first as `kage/<version>` and
  then as a person. The sites an exit was ever chosen for are now
  remembered with its address, and no persona on that address reads any of
  them, for good, also after the entry was taken out and put back: other personas do. A session whose persona has such an
  address is `409 session_persona_conflict` there, with the new constraint
  `egress.plain_exit`; a fetch nobody else could make ends with the new
  reason `known_as_plain_exit`; `kept_from` in `GET /v1/admin/proxies` and
  `kage persona show` name the sites. The other order is closed as well: an
  entry that loses its country is never the plain exit of a site a persona
  read from its address. It is still better to add a new entry.
- **A declared list may be cut by more than half in one edit (F72).** The
  file is the operator's own word, so its entries are retired after
  `proxies.missing_syncs` syncs whatever share of the pool they are;
  before, `provider_list_suspect` stopped it. An empty list still retires
  nothing, and so does a list from a provider's API that came back shorter
  than half the pool. The log and `kage proxy list --sync` (`"sync"` in
  `--json`) say how many entries went and how many proxies were retired.
- **A declared proxy's `url` may name port 80 (F341).** It was refused as a
  `url` that names no port.
- **A Firefox page hears that another tab is in front of it, as in a
  person's Firefox (F282, ADR 0021).** Camoufox's driver kept every page
  focused and shown: a page heard no `blur` and no `visibilitychange` and
  read `document.hasFocus()` true behind another tab. The two statements
  are taken out of the pinned build at install; the page now hears what a
  stock Firefox 156 tells it, and has the focus from its first script. One
  statement is added, and the engine puts the page in front again where it
  must, so that a page also has its focus back from a window it opened and
  hears of it once, as in a stock Firefox. A window that opens has the
  keyboard focus as soon as it is shown, as a window manager gives it, and
  the persona goes back from it once its page has the focus, so the page
  hears once of one that closes as it loads too. A profile that ran the build
  as released has its `startupCache` removed at its next start.
- **A tab opened at a very long address no longer breaks its flow's answer
  (F293).** `opened_tabs` says in words that such a tab was opened, where
  its address has more than 8192 characters, and the words end on the tab's
  origin, as in `an address of more than 8192 characters at
  https://ads.example` (F415).
- **In Firefox a file that breaks off ends its request soon after (F389).**
  A visit whose file the site hung up on ended as `aborted`. It ends as
  `navigation_failed` now, as in Chrome. A file that only pauses is waited
  for as before. While another file is under way it stays `timeout`.
- **In Firefox a flow goes on after a download of its page broke off (F390).**
  The browser shows a message of it in front of the page, and the flow's
  next step failed with `a window of the browser's stays in front of the
  flow's page`. Kage closes the message after a short pause, with Escape.
- **A visit closes that message too (F477).** In Firefox the wheel and the
  clicks of a visit were lost behind it, so the page was read less far than
  meant. It is closed in the same way. A visit goes on where it stays.
- **A window or a tab that opens in the middle of a typed text no longer takes
  letters of it unnoticed in Firefox (F282).** Kage presses no key from when the
  window is made until the page has the keys again, and types on from the first
  key the page was not given. What it was given is read from the browser's own
  count of its events and from the field. Where nobody can tell which that is,
  or an accent was lost, the step fails with `something came in front of the
  page as the text was typed` and the reason; it said `ok` before.
- **A tab that opens and closes itself at once no longer takes a letter of a
  typed text unnoticed in Firefox (F382).** It was gone before Kage looked,
  the letter of that moment was missing and the step said `ok`. Kage counts
  such a tab as something that came in front, as it does a window, and types
  the letter again or fails the step.
- **A tab or a window that opens in the middle of a typed text no longer takes a
  letter of it unnoticed in Chrome (F357, F372).** About one such text in ten
  lost a letter, or kept the sign of an accent alone (`a´bcd`), and the step
  said `ok`. Kage now types on from the lost key if the page got no `keydown`
  for it either. **Otherwise the step fails** with `something came in front of
  the page as the text was typed` and the reason. In Chrome it always does so
  for a field in a frame of another site when something opened during the text,
  and nearly always for a letter whose own `keydown` opened a window (spec
  §10.5). One case still says `ok`: an `Enter` whose own `keydown` opens a
  window may not send the form. A text during which nothing opened never fails
  for any of this. Its end may take up to 0.25 s longer: in such a frame, or
  where `Enter` leads to a slow page.
- **Level 1 sends a complete `ClientHello` when it returns to a site.** It
  resumes sessions of TLS 1.3 that are still valid, and no others: a site
  with TLS 1.2, or one whose session has expired, gets the hello of a first
  visit (ADR 0017).
- **A cookie of level 1 no longer replaces a newer `Secure` one of the
  browser's (F326).** When a page asked for over http led to https, Kage did
  not see the `Secure` cookies the browser got there, and could put an older
  plain cookie of level 1's in their place. Kage now asks the browser for
  what it holds for the host, whatever the scheme of the page. Two things
  follow: level 1 sends such a `Secure` cookie over https, as one browser
  with one jar does, and a cookie that became `Secure` at level 1, or no
  longer is, reaches the browser before the next page over http too (spec
  §6.4).
- **A page that was cut is no longer judged by the text it lost (F88).**
  A page whose first part, up to `max_body_bytes`, holds little or no
  text was judged a blank page, a captcha wall or a consent wall, which
  cooled its persona. The rules that count (visible text, body bytes,
  shown frames) now abstain on a cut body where the missing part could
  change their answer. Where the cut part is what is judged (the next
  entry says where), a wall with a status 200 that only its little text
  gives away is therefore `ok` with `truncated: true` when a caller asks
  for fewer bytes than the wall has, and one with a 403 or 429 is a
  `generic` block with the short cooldown instead of the vendor's. The
  signature file's `settings.max_body_bytes` (16 MiB as shipped) bounds
  only what the patterns scan; the counts are of the whole body. A page
  that was neither cut nor longer than that is judged as before.
- **A caller's small `max_body_bytes` hides no block page at levels 2 and 3
  (F88).** The browser's document is judged by what the operator's
  `http.max_body_bytes` lets in, and cut to the request's limit after the
  verdict. The answer, its extraction and what is stored are the same cut
  as before, and `truncated` still speaks of the request's limit. While
  such a page is read, Kage holds as much of it as for a request without a
  limit. As before, a request with `raw`, a flow with a step that captures
  a page, and levels 0 and 1 are judged by the part that was asked for.
- **A page whose document holds half a character pair is read at levels 2
  and 3.** A script can write one, and Kage could not read the sidecar's
  answer that held it unless the document was cut. It is U+FFFD now, as it
  was in a document that was cut.
- **The same holds for every other text of a page (F370).** Half a character
  pair in one line of the console, captured with `console`, made the whole
  answer unreadable. The sidecar now writes U+FFFD for one in every text of
  a page. A cookie that holds one is left out instead (F373).
- **A turn that was not used is given back whole (F283).** A caller that
  went away just as its fetch got its persona, and a persona that became the
  site's scout while the fetch waited, left things counted for a page nobody
  asked for: the page of the persona's day; the one trial of a paused
  site, which then stayed paused until that trial timed out; the persona
  as a reader of the site, which could not be its scout for 30 days; and its
  seat on the later sites of a flow. All of it goes back now.
- **A site named by an IPv6 address has readers (F283).** The choice of its
  scout, and of its plain exit, took a persona that had read the site.
- **A Firefox PDF holds the page it was asked for, also after another tab
  was open (F346).** In 2.2.1 and earlier a print that such a tab had still
  to finish could be taken for the page's own.
- **A one-word refusal is pressed only where the dialog says what it
  refuses (F332).** In a dialog of no known platform, the persona presses a
  "Decline" only where the text of the dialog says "cookie" and something in
  it accepts, in the words of `policies/consent-dialogs.yaml`. Else it does
  not press it or open the dialog's settings; a dialog with no other refusal
  is left and, unless another is answered, reported as `no_control`.
  A refusal of more than one word ("Reject all") is pressed as before, and
  so are the dialogs of the platforms the file names. A dialog that is left
  because the file lacks the words of its accepting button is answered once
  they are added to `accept`.
  The persona may go on to another dialog that the page shows.
- **After its answer to a consent dialog a persona goes on as anywhere else
  (F338, F339).** Where the click opens a tab, the persona looks at the tab
  as in a flow and goes back to its page; the tab is closed then. Where the
  page loads again, or leads to another one, the persona waits for it and
  rests on the new document before the first turn of the wheel, as on every
  page. Both are part of the 30 s a visit has for an answer: no time limit
  changes. Where the answer starts a download, the page stays and the persona
  goes on from where it is (F375).
- **A Firefox persona's window is placed and sized as the browser can show
  it (F298, F302).** Chrome personas are not affected.
- **A card is drawn that fits the processor of a new Firefox persona
  (F303).** The same seed may give a new persona another card than before,
  and everything else as before.
- **Four log lines of the server name an address by its origin only
  (F318).** They wrote it whole, with a path and query that may hold a
  token: what the SSRF guard refuses of a browser's page, its redirects
  and a flow's pages.
- **A sidecar that refuses an import whole no longer costs level 1's new
  cookies.** When a sidecar answered `invalid_request` to the cookies level 1
  hands over, Kage took them for sent, and a cookie the browser had never held
  was not offered again. It is now, before the next page. A cookie whose path
  is longer than 2,048 characters (one without a `Path`, set by a page with
  such an address) made the sidecar refuse every other with it: it stays with
  level 1.
- **A self-test that read no page no longer says it passed, nor has a score
  (F77).** The sidecar's report said `passed: true, score: 100`; it says
  `passed: false` and `complete: false` now, and is counted as
  `sidecar_selftests_total{result="incomplete"}`. Kage stores no score for
  such a run, so `kage_selftest_score` has no sample for the persona until a
  run reads something, and the admin API's `browser.score`, the `score` of
  `kage selftest browser --json` and of `kage persona selftest --json` are
  null there; the self-test's table says `no score`. As before, the run
  cools nobody down, the commands exit non-zero, and the verdict is
  `inconclusive`.
- **A persona whose old browser is still closing costs a request no attempt
  (F266).** The sidecar refused to open its new browser as `internal`, a
  failure; it is `context_busy` now, which Kage waits out.
- **A link entry's click answered with a `304` Chrome kept no page for is
  that answer (F260).** It ended as a timeout, or behind a redirect as a `download`;
  the result now has the site's `304`, as a typed address has.
- **A flow's `back` from a page whose next one has not answered goes back
  (F352).** With `human: false`, a step after a click to a slow address
  failed (`net::ERR_ABORTED` in Chrome, `NS_BINDING_CANCELLED_OLD_LOAD` in
  Firefox) though the browser went back, and the result could name the slow
  address as `unanswered_url`, or the page the flow had left. A redirect of
  that load the browser tells of only as it goes back, or after, is not
  taken for the page that came back either (F351, F353).
- **A sidecar whose browser engine does not start ends its process.** The
  sound server it had started kept the process alive without a server in it,
  so no restart policy started it again.
- **A Chrome that ends as it starts no longer holds a page up for a minute
  (F285).** One that crashed or was killed just before its first page was
  ready could hold the opening of its persona's browser for 60 s: the
  browser driver waited on for the page. The Chromium sidecar now watches
  the browser's process while it starts, answers `browser_launch_failed`
  about a second after its end and says how it ended; Kage then tries again
  as after any browser that did not start. The driver package and what the
  browser is started with are unchanged.
- **Two runs of the sidecar's tests on one machine no longer fail each other
  (F376).** The tests of the virtual displays take display numbers of their
  own. Only the tests were affected: servers side by side already moved on to
  the next number.
- **One cookie with a very long path no longer keeps a host's other cookies
  from level 1 (F367).** A page deep in a site that sets a cookie without a
  `Path` gives it the page's directory. Where that was longer than 2,048
  characters, the Chromium sidecar could not answer the export at all. In
  Firefox such a cookie (of more than 1,024 characters) is sent nowhere, yet
  it was exported as one of `/`, and level 1 sent it to every page. The
  sidecar leaves both out now and logs how many there were.
- **Cookies of an IPv6 host or a name with an underscore move between the
  browser and level 1 (F368).** The sidecar refused the origin of both, so
  level 1 never had the browser's cookies of such a site, nor the browser
  level 1's. A `forwarder.advertise` whose name has an underscore, as a
  compose service may, was refused at every start of a browser and works now.
- **A cookie with half a character pair no longer keeps a host's other
  cookies from level 1 (F373).** A script can write one into a cookie's name
  or value. Chrome keeps it, and Kage could not read the sidecar's answer
  about that host at all. The sidecar leaves that one cookie out now and logs
  how many there were, so level 1 goes without it; and level 1's own cookie of
  the same name does not replace it in the browser.
- **`forwarder.advertise` with an IPv6 address is refused at the start
  (F377).** Kage took one, and the sidecar then refused every start of a
  browser, since the pinned Firefox finds no proxy there. The configuration's
  error names the key now. No browser ever started with such an address.
- **After an engine upgrade a persona has level 1 at once, as the new browser
  (F315, ADR 0024).** A persona moved to the new version only when its browser
  opened, so a Firefox persona of a version without an http profile ended
  level 1 with `level_unavailable` until then. It is moved before its first
  level 1 request now, which starts no browser. Level 1 is sent only by a
  persona of the version `engines.<engine>.browser_major` names; where the
  sidecar cannot move it, nothing is sent. `kage persona show` says when a
  persona waits for that move (`http_path_moves_to`).
- **A persona's cookies keep one order at both levels (F447).** The jar of
  the http path gives a renewed cookie the place the persona's browser gives
  it, and the order moves with the cookies in both directions.
- **A cookie named `__Http-…` or `__Host-Http-…` needs `Secure` and
  `HttpOnly` (F448).** Both browsers refuse one without them; level 0 and
  level 1 took it and sent it back.
- **Only spaces and tabs around a cookie's attributes are skipped (F454).** A
  no-break space or another Unicode space there is a character as any other to
  both browsers: `Max-Age=0` with one behind it deletes nothing, and level 0
  and level 1 took it for a deletion.
- **A cookie a site did not write in UTF-8 is left out instead of being sent
  wrongly (F409, F410).** Of a word in Latin-1 level 0 and level 1 made
  U+FFFD and sent that back. Kage's jar cannot hold such a cookie as the
  site wrote it, so level 0 goes without it now, and the log counts how many
  there were. Firefox makes U+FFFD of a value itself: the level 1 of a
  Firefox persona still sends that, and leaves a cookie out only for its
  name.
- **A cookie without a name is sent at level 1 as the persona's browser sends
  it (F429).** After `Set-Cookie: x` Firefox sends `x=`, and it takes no
  cookie from `=x`; level 1 sent `x` for both. Chrome sends `x` for both and
  refuses one whose value looks like a cookie with a name (`=x=y`) or begins
  with a prefix such as `__Secure-`, which level 1 took. One a site ended at
  level 1 now goes in Chrome too, which refused the deletion.
- **`kage cookies list` and `clear` take an IPv6 address as `--domain`
  (F378).** It was refused, so the cookies of a site at such an address could
  be cleared only with the whole jar. It is written with or without its
  brackets, and what is remembered of the site's assets goes too.
- **A host whose name has an underscore is taken wherever Kage takes a host
  (F379).** A fetch of `my_shop.example` worked, but the policy preview and a
  site's scout answered 422 for it, and it could not be part of an origin in
  `server.cors_allowed_origins`, `webhooks.allowed_origins` or
  `webhooks.private_origins`.
- **A cookie of Firefox whose name is not written in ASCII keeps its name
  between the browser and level 1 (F399).** A cookie named `müsli` reached
  level 1 as `mÃ¼sli`, which the site then got, and one that level 1 had
  renewed went into Firefox beside the old one. Its name is now the same on
  both sides. One a site wrote in Latin-1 stays with the browser, and the log
  counts it.
- **A browser that did not open no longer counts against the site it was for
  (F422).** At levels 2 and 3 an attempt can fail before its browser is open:
  the browser does not start, the sidecar is full or away, the persona's
  proxy cannot be used. It asked the site nothing, and was booked as if it
  had. As the trial of a paused site it was not given back: the request was
  not tried again, and the site stayed `domain_paused` for up to
  `scheduler.breaker_trial_timeout` (10 min) more. It was also a page of the
  persona's day on the site, moved the time it last asked there, and a visit
  it was to begin held one of the site's seats. The trial, the page and the
  time go back now, and the seat is free unless a session holds it. Such an
  attempt is still a failure, and spends a retry as before.
- **Nor does an attempt at level 1 that failed before it could ask the site
  (F439).** Where the persona's proxy cannot be used, it has lost its http path,
  or its cookies cannot be read though the database answers, the site is asked
  nothing at level 1 either, and the attempt was booked as if it had been. It
  gives back the same now.
- **Nor does one at level 1 whose proxy refused the login (F450).** When the
  provider's proxy answers `407` to the tunnel for an `https` page, nothing
  reached the site. It gives back the same. The attempt is `proxy_failed` and
  retried as before.
- **Nor does one whose proxy could not be connected to, or may no longer be
  used; and a browser's page counts as level 1's does (F459).** An attempt at
  level 2 or 3 gives the same back when the tunnel to its own `https` page
  fails in one of these ways, unless something else of its browser may have
  reached a site meanwhile.
- **A trial that could not be booked is no page either (F460).** Where the
  store failed between the two writes, a request that never left stayed a page
  of the persona's day on the site. They are one transaction now.
- **A click on an element one or two pixels high or wide lands on it (F426).**
  It could land on the pixel beside it: the step said `ok`, and the page heard
  a click on something else. A click on any larger element lands where it did.
- **A trial of a paused site that is given back is only its own (F440).** A
  request that held the trial for longer than
  `scheduler.breaker_trial_timeout` (10 min) and then gave it back ended the
  trial of the request let through after it, and a third request went to the
  site at once.
- **Two servers on one database send one trial to a paused site, not two
  (F451).** Each could choose a request as the trial at the same moment, and
  both went. The one that comes second is refused `domain_paused` now, with
  the moment to ask again, and a job's item waits for it.
- **In Chrome a click or a key reaches a page that shows nothing yet (F421).**
  Chrome drops what the mouse and the keyboard do to a new page until it has
  painted something, for about half a second at most, and the step said `ok`.
  A `click`, `hover`, `type`, `select` or `press` now waits for the page's
  first paint, or for 0.65 s after the page loaded where it paints nothing, at
  most 2 s. A page that shows anything takes no longer.
- **A persona opens its Chrome again after its sidecar's container was
  replaced (F515).** When the container was stopped, killed or replaced with
  a browser open, Chrome left a lock in the profile that named the old
  container. In the new one it never started on that profile again, and
  every visit of that persona ended with `provider_error`, `sidecar_error`.
  Such a lock is cleared now before Chrome starts, and never that of a
  browser that still runs.
- **A sidecar that is told to stop closes its browsers properly (F515).**
  They were killed, and what they had not written to their profiles yet was
  lost. A visit under way is now ended and answered; before, the stop waited
  for it until Docker killed the sidecar. The sidecars have
  `stop_grace_period: 45s` in `deploy/compose.yaml`: take it over if you run
  a compose file of your own.
- **A page whose connection ends half way is no page (F516).** At levels 2
  and 3 Firefox gave what had come as `ok`, and Chrome waited out the
  request's time and said `timeout`. Where the connection ended inside the
  answer's head, both took it for an empty page, Chrome over plain `http`
  only. These now end soon with `navigation_failed`, and no part of the page
  is returned. Of a page with a length of which not one byte came, Firefox
  drops the head itself: `status` is `null` and there are no headers (F646).
  An error answer with an empty body is whole, and is not said to have
  broken off, however it says that it is empty (F658). A head that broke off
  is still taken for an empty page where the number of bytes that came does
  not tell it from a whole one, as in Firefox where it ended inside a
  header's name. One case is left in Firefox: an error page sent in chunks
  that ends without its last one is given as far as it came.
- **A proxy that never answers is no longer the site's timeout (F517).** At
  levels 0 and 1 the client gave up on an `https` page before the forwarder
  could say that the proxy was silent. The attempt ended `timeout`, counted
  against the site, and the proxy was probed only when it was due. It ends
  `proxy_failed` now, and the proxy is probed at the next turn. Under
  `egress.mode: direct`, a site that takes no connection may end
  `connection_failed` after 20 s where it was `timeout` after 15 s.
- **A session's fetch stays the session's when a job carries it on (F514).** A
  fetch with a `session_id` that outlasted `scheduler.sync_wall_time` lost its
  session once its job had been put off or the server had restarted: any persona
  made it, without the session's cookies, also after the session had ended. The
  job is in the session now (`session_id`), and fails with `session_not_found`
  once that has ended.
- **A server that takes over another one's jobs waits for its browsers (F523).**
  Where a server was killed or stood still, its browsers stayed open for a while,
  and the next server's pages failed with `context_conflict`: 11 of 12 in one try.
  A job's page waits until they are closed now, and that costs it no attempt.
- **A page is not failed for a database that is held up for a moment (F522).**
  Where the database could not write down that a persona was about to ask for a
  page, for a lock of 45 seconds for example, the page failed for good, though its
  site had not been asked. A job's page waits a minute and is tried again. A fetch
  ends with `provider_error`, the new `reason` `store` and `retry_at`.
- **A page with an odd status or a zero character is stored (F521).** A
  status from 600 to 999 (some sites answer `999`) is returned as it came,
  and a zero character in what a page holds is stored as U+FFFD. Both were a
  `500`, and the request never ended.
- **One long link stops no crawl (F520).** A link of some 3000 characters or
  more made the database refuse everything the crawl had found. Links are
  read up to the 8 KiB an address may have.
- **A cancel ends a crawl that cannot be saved (F520).** Where the database
  refused what a crawl had found, the crawl was tried again every half a minute,
  and neither a cancel nor its deadline ended it. It ends with the pages that are
  stored now. And a cancel no longer waits for the end of that half a minute, in a
  job of any kind.
- **A flow is one page of its key's day, always (F518).** The pages its steps
  captured counted towards `daily_page_budget` as well, but only after a restart or
  two minutes without a page of the key.
- **A job cancelled while its browser starts no longer leaves a browser Kage
  does not know (F524).** Each one took a place of its engine. After three,
  every other persona of that engine was refused `context_limit` for up to
  six minutes.
- **Two browsers that start at the same time no longer take each other's
  place (F525).** With every place of an engine kept by an idle persona, the
  second of two starts was refused `context_limit`, which cost the request a
  retry, or failed it where it had none.
- **A level-0 fetch with your own `Cookie` or `Authorization` says why it ended
  (F536).** One that a job carried on and that then had to wait, for a paused site
  for example, waited in vain and ended `interrupted`, since Kage stores no
  credential. It ends at once now, with the real `reason` and, where Kage knows it,
  `retry_at`. `GET /v1/results/{id}` shows `retry_at` for every result that has one
  now; before, only the fetch's own answer did.
- **A job waits for the persona that is back first (F537).** With one persona kept
  from a site for hours and another one's proxy about to come back, a job was put
  off for the hours.
- **A job waits for a visitor on the last page of its burst (F538, F618),**
  as for one between two pages. It took another persona to the site instead.
  It concerns sites with a `domain_concurrency` of 2 or more. A visitor that
  reads another site meanwhile is not waited for.
- **A persona whose proxy failed once goes before one that is asleep (F539).** A
  single failed connection was enough for a page to wake another persona in its
  night.
- **A job's item says what it waited for after a restart, too (F549).** Where a
  server stopped while the page was about to be asked for again, and the job's
  deadline came before a server took it up, the item said `expired: waiting`. The
  API's document names `plain_exit_unavailable` among the reasons of a paused job.
- **A redirect to an address in Latin-1 is followed to the right page
  (F535).** Where a site's `Location` was no UTF-8, levels 0 and 1 asked for
  an address with replacement characters (`%EF%BF%BD`), which the site does
  not have. They now ask for the bytes the site sent (`%FC`), as the
  browsers do; so does an asset's redirect.
- **A cookie ended with an unusual date is gone at level 1 too (F550).**
  Firefox reads an `Expires` without a time, without seconds or of numbers
  alone (`01/01/1970 00:00:00`); a Firefox persona's level 1 kept such a
  cookie. It now reads the date as Firefox does. A year before 1601 ends a
  cookie at every level.
- **A failed attempt says how long it took (F552).** `attempts[].total_ms`
  was 0 for an attempt that ended without an answer. It is now the time
  until it failed.
- **A mistake in a declared proxy list is named (F540).** In the YAML form,
  `static_list_invalid` and the refusal at start described the whole form,
  whatever was wrong. They now say, for example, `entry 2: port: found a
  text, expected a whole number from 0 to 65535`, or the line where the text
  is no YAML. The sources of a list at a URL do the same. A list file that
  is gone, or that Kage may not read, was said not to parse. The alert now
  says that it cannot be read, and why.
- **`kage proxy retire` counts the sites a persona is the scout of (F534).**
  Level 0 of such a site leaves through the scout's proxy where the site has
  no plain exit of its own, and the command showed 0 sites for it. It has a
  second count now, "SCOUT OF (SITES)", in the JSON `scout_of`.
- **A secret written into a `*_FILE` variable is no longer repeated
  (F511).** `KAGE__WEBSHARE__API_KEY_FILE` and its like take a file's path.
  Where the secret itself stood there, the refusal, and so the log, showed
  it as the path that cannot be read. It now names the variable and the
  reason only.
- **The documents say more.** What `extract` leaves out by its role:
  messages with `role="alert"`, menus and search fields (F547). That a plain
  `http://` request whose proxy ends the connection without an answer is
  `connection_failed`, since it cannot be told from a site that did the
  same. That of two hosts of one domain each hands its cookies to the
  browser by itself (F551). That a page's `confirm` is answered no and its
  `prompt` with nothing (F548). And that only a PDF that differs from what
  was asked for has a note (F554).
- **A flow's `scroll` goes up as well, and scrolls a page that scrolls in a
  box (F530).** A step to a `depth` above where the page was did nothing and
  said `ok`; so did one in an app whose document stands still and that
  scrolls in a box. Both are scrolled now, by hand and with `human: false`.
  A visit scrolls such a box too, and no longer ends early, with
  `scroll_ended_by: page`, because a list, a frame or a map under the
  pointer took the wheel. By hand the way up takes as long as the way down:
  a long page may need a longer `timeout_ms`.
- **In Chrome, a flow stays on its page where that page shows a tab again
  that it had opened under a name (F531).** The next clicks and typed text
  could go into that tab while the steps said `ok`. A `type` or `press`
  whose keys the page did not all hear while such a tab is open now fails.
- **A flow in Firefox gets back to its page from a tab that opened (F533).**
  The page could be left without the keys, and the step failed after about
  four seconds. The flow goes back only once Firefox has changed to the new
  tab, and again while the step has time.
- **A `select` takes the option it was asked for (F528).** The arrow keys
  were counted over options an open list passes over, so a list with a
  separator gave another one. In a list that is open on the page
  (`multiple`, or a `size` above one) the option itself is clicked, and is
  the only one chosen then.
- **A date and a time are typed from the first part of their field (F544).**
  After a click on a colour in Chrome, the next step no longer types and
  clicks into the colour window.
- **With `behavior.typos`, a field that refuses a wrong key keeps its right
  letters (F532).**
- **A `type` or a `press` fails with `browser_ended` where the browser ended
  meanwhile (F541).** It said `ok`.
- **`opened_tabs` names a tab that has closed itself (F553).** A receipt or
  a sign-in window that closed before the step ended was in no step's list,
  though its site was asked for it.
- **A failed step no longer blames a window that never was (F553, F575).**
  Its error could end with `1 ms of the step's time passed at a tab or a
  window the page had opened`.
- **A step of a flow that ran out of time writes nothing more (F557).** Its
  screenshot or PDF was still written, for nobody, and it could set
  `documents_truncated` on the flow's last page.
- **In Firefox a click with `human: false` on a link that the site redirects
  to `mailto:` ends at once (F573).** It waited out the step's whole time.
  It now fails as a click on a plain `mailto:` link does: `a window of the
  browser's stays in front of the flow's page`.
- **Firefox prints a page that opens a window at that moment (F572).** A
  window or a tab that came just as a PDF was made took the keys that print
  the page. The PDF was missing after 18 seconds (`not_taken`), and that
  browser made no other. Kage now puts the page in front and prints it
  again.
- **Waiting for an idle network waits for what runs now (F542, F543).** The
  flow step `wait_for` with `network_idle` was done at once if the page had
  been quiet before, whatever it asked for since. In Chrome it could also
  run out of time over an answer the page never read. Kage now counts the
  page's requests itself: the step is done after half a second without one,
  counted from its start. `wait.until: network_idle` counts the same way
  after the load. A request that is never answered, or a stream, keeps it
  waiting until the time is up: wait for a `selector` there. In Chrome an
  answer with `Cache-Control: no-store` to a `fetch` counts for five seconds
  at most. What a page asked for that the tab has left no longer counts,
  also where the page itself went back to one that Chrome had kept (F681).
- **A flow may follow as many redirects as a fetch (F570).** A flow's page
  counted one redirect too many, so that one with exactly
  `http.max_redirects` (10) redirects ended the whole flow as
  `too_many_redirects`. An address that a script, and no redirect, led to is
  no longer counted either, for a flow and a fetch alike.
- **`raw_body` is right in every encoding at levels 2 and 3 (F565, F566).**
  With a Chrome persona, a page in KOI8-R, EUC-JP, GB18030 or UTF-16, for
  example, came back garbled, and its artifact was not what the site sent.
  In both browsers a UTF-8 byte order mark was lost. The artifact now holds
  the site's bytes; where Chrome has only text, it holds that text in UTF-8
  with a byte order mark. After a step back in a flow, `raw_body` is no
  longer missing; with a Chrome persona that holds for the last two
  documents, and `missing` says `not_kept` for an older one.
- **Levels 0 and 1 read a page in the encoding the browsers take (F567).**
  With two `Content-Type` lines the last one counts, a `charset` nobody
  knows no longer gives way to a second one in the same line, and an HTML
  page that names its encoding only in an XML declaration is read by it. A
  stored `raw_body` artifact and a sitemap go by the same `Content-Type`
  line.
- **A preflight or a redirect whose body never ends no longer uses up the
  fetch's time (F567).** The next request goes out after a second at most.
- **Chrome names a downloaded file as the site does, in any letters
  (F546).** A name with a letter outside ASCII, `résumé.bin` for one, came
  back as `download` in `download.file_name`. The documents now also say
  what the field holds where the site gives no name: the last part of the
  address, or a name of the browser's own.
- **An answer from the cache names files of its own (F562).** The bodies of
  the page's XHR responses were named by the first visit's artifacts: with
  `cache.shared` another key got a `404` for them, and so did the same key
  once the first result was gone. The documents now say when artifacts and
  purged files go, and that a purge's `requests` counts those of jobs.
- **A screenshot or PDF nobody took no longer stays on the sidecars' volume
  (F571).** One of a refused page, a repeated attempt or an abandoned call
  was left there. The retention job removes it after an hour.
- **A proxy that stays silent until a short time is up is probed (F569).**
  With a `timeout_ms` below `forwarder.connect_timeout` (20 s), or on a
  plain `http://` page, the attempt ended `timeout` and the proxy was probed
  only when it was due. It is probed at the next turn now. Where the proxy
  had not even taken the connection, the attempt ends `proxy_failed` and
  counts nothing against the site.
- **A proxy is retired only after three syncs in a row without it (F568).**
  A list too short to be believed did not end the row, even where it named
  the proxy.
- **A waiting time given as a date is read (F568).** A `429` whose
  `Retry-After` is a date was taken for one that does not say how long. This
  holds for lists at a URL, the Webshare API and the reputation lookup.
- **A persona that cannot be replaced stays (F563).** `kage persona
  regenerate` and `POST /v1/admin/personas/{id}/regenerate` retired the old
  persona before the new one was generated, so a call that failed left its
  proxy with none.
- **An admin call goes on to its end when its caller hangs up or is answered
  `408` (F574).** It was dropped where it waited: a persona retired that way
  kept its sessions and http cookies, and the audit trail did not show how
  the call ended.
- **An open refused because the persona's browser still closes counts as
  `refused` (F556).** `sidecar_context_opens_total` counted it as `failed`.
- **A flow's clicks and texts at the top right of a page in another language
  reach the page in Chrome (F585).** Chrome offered to translate a page that
  is not in the persona's language, in a bubble that opened by itself over
  the top right of the page and stayed. It took every click and key meant
  for what was under it, and each step said `ok`. Chrome no longer offers
  it.
- **In Chrome a click at the page's top right reaches the page after a
  restart too (F580).** After a browser that did not end by itself, every
  later start of that persona's Chrome showed "Restore pages?" over that
  corner, and a click there was lost while its step said `ok`. A minute
  after such a start Chrome now drops the session cookies nobody used for
  seven days, as it does after any other end.
- **A Firefox persona with a Mac goes back with Cmd+[ (F576).** It pressed
  Alt and the left arrow, a word to the left on a Mac. It still does where
  its keyboard layout has the `[` only with another key, as the German one.
- **A page that broke off after a redirect is named by its own address
  (F622).** `final_url` was the address asked for, beside the status and
  headers of the page the redirect led to, and the failure counted against
  the first site.
- **A persona's browser finds a server that came back at another address
  (F560).** After a killed server's container was made anew, its first pages
  at levels 2 and 3 could end `proxy_failed` for a minute or more. The
  sidecar now starts such a browser anew, on the same profile.
- **A request refused beside the trial of a paused site has a `retry_at`
  (F561).** It had none in that very moment, and a page of a job refused so
  waited a minute.
- **In Chrome a flow goes on after its page has opened the print preview
  (F579).** A page that calls `window.print()`, as it loads or on a click,
  stood still behind Chrome's print preview, and the next step failed after
  ten seconds. After a short look the persona now presses Escape and goes on
  in the page, which hears `afterprint` as of a person; nothing is printed.
  A visit that scrolls or dwells closes it in the same way. Where a window
  the page opened prints, such as a receipt, the persona closes the preview
  there and comes back. A page that opens one after another has three closed
  a step. Where one stays, the error says that Chrome's print preview is
  open over the page.
- **"Save password?" and the bubble of a finished download no longer lie
  over the page in Chrome (F635).** Each opened over the page's top right,
  after a form with a password was sent or a file had come, and took the
  clicks and keys there while the step said `ok`. Both are off in the
  profile, as a person can set them.
- **A flow whose time is used up keeps its result (F625).** Where the last
  page took too long to read, picture or print, the whole answer was lost,
  with every step's result. The final page now has what was read in time,
  and `missing` names the rest with the reason `timeout`.
- **A picture or a PDF that Chrome refuses no longer costs a flow its whole
  answer (F634).** `missing` names it.
- **A flow's step has what it asked for in its result.** An `extract` step
  with `include: ["console"]` has the page's log up to there; it had
  `console: null` (F610). `side_effects` of a `pdf` step names `beforeprint`
  and `afterprint`, and that of a full-page `screenshot` step in Chrome
  names `resize`; both were always empty (F583).
- **A click that closes the flow's own tab is done (F632).** Firefox lets a
  page do that. The step failed with `tab_closed` though it had done its
  work; it is `ok` now, the step after it says that the tab closed, and the
  job ends with `tab_closed` as before.
- **A failed click names the site's address in Chrome too (F582).** Where a
  click led to an error answer with nothing in it, `final_url` and the
  step's error said `chrome-error://chromewebdata/`. They name the address
  now, and `status` is the one the browser saw.
- **A page with long lists no longer uses up the time of a visit or a
  `scroll` step (F630).** After each turn of the wheel the hand rested for
  the text a list hides as well. It rests only for the text that shows.
- **A slow page is dwelled on in full (F626).** At level 2 a page that took
  most of `timeout_ms` to come was left sooner than the policy's `min_dwell`
  says. Such a fetch may take longer than `timeout_ms` by its dwell.
- **A page that goes on loading is read at once in Firefox (F620).** Each
  `extract` of a page that never finished loading took 10 s, and so did the
  naming of a file whose bytes were not asked for.
- **A flow that only waits is answered when its sidecar stops (F624,
  F647).** A `wait_for` with `ms` or `url` went on after its browser had
  ended, and with more than some 40 s to go Docker killed the sidecar before
  the flow had its answer. The wait ends with the tab now, and the step says
  why. A page's `extra_ms` and its dwell end the same way.
- **A PDF that a site shows in Chrome is returned as the file (F609).**
  `raw_body` held Chrome's own page around it. It is the PDF now. `missing`
  says `not_kept` for one of more than 16 MB and for one that came with a
  `Content-Encoding`.
- **A full-page picture of a very large page is right in Chrome (F578).**
  Past 16,384 pixels a side it showed something other than the page, and
  nothing said so. It holds the first part of the page now, and
  `capture_notes` says `cut`. A PDF has no such limit.
- **The end of a cut page is whole (F614).** A page that is not UTF-8 and
  was cut at `max_body_bytes` could lose its last characters at levels 2 and
  3.
- **A result without a document says so (F615, F633).** `missing` names what
  was asked for as `no_document` for an empty `4xx` over `https` at levels 2
  and 3, and for a flow that ended with no page. `dom_html` is null, not an
  empty text, where the document could not be read.
- **In Firefox a broken download after one that was only named ends soon
  (F581).** It took the whole time of the request and ended as `timeout`. It
  is `navigation_failed` now, soon after the file broke off.
- **Levels 0 and 1 unpack a body as the browsers do (F643).** With
  `Content-Encoding: GZIP`, `x-gzip` or a list of codings the caller got it
  still packed, and the outcome was `ok`. A `deflate` body without zlib's
  header failed.
- **Half a page is no longer taken for a whole one at levels 0 and 1 (F641,
  F642).** One was where the proxy broke off a plain `http://` answer
  without a length; it ended in order for the client. The other was an
  HTTP/2 answer that ended before its `Content-Length`; it could be cached
  as well. Both have failed now.
- **`egress.direct.private_names` opens names that no public site has
  (F613).** Under `egress.mode: direct` a listed `nas.home.arpa` or
  `printer` was refused with `ssrf_denied` all the same. It is fetched at
  every level now, on redirects and in crawls. Only the exact names count,
  and `localhost`, `localdomain` and names under them stay refused, which
  `kage config check` says.
- **The right proxy is probed after a failed redirect (F644).** Where a
  level-0 redirect to another site failed at that site's exit, the first
  site's exit was reported and probed.
- **A failed fetch says how long it took (F627).** `timing.total_ms` in the
  answer of `POST /v1/fetch` was 0 for it, and right only when the result
  was read again.
- **One slow write no longer holds up every site (F598).** Taking back a
  turn that nobody used could wait minutes for a lock, and no site got a
  turn meanwhile.
- **A persona that will not come back to a site leaves its seat at once
  (F587).** After a block on a flow's later page, after a redirect to a site
  that turned it away, or at its daily cap, it kept the seat for
  `scheduler.visit_idle` (10 minutes).
- **What Kage itself cut short is taken up again also where only one persona
  can serve it (F631).** After a stop, or where a flow was not let click
  because the database was away, the retry left the persona of that attempt
  out. With a single persona for that browser the request was not made
  again.
- **A flow that fails on the page of a site whose pause has just ended gives
  the trial back (F596).** The site stayed shut for
  `scheduler.breaker_trial_timeout` (10 minutes).
- **`retry_at` no longer names a moment at which the persona is asleep
  (F589).** In the last gap before bedtime it named the end of the gap, not
  the morning.
- **A block that comes while the scheduler reads the facts is seen (F599).**
  One more request could go to the site.
- **The alert `domain_paused` says when one failed trial was the reason
  (F597).** It named the threshold's count of attempts within an hour.
- **A very long `scheduler.retry_pause` or `scheduler.visit_start_spacing`
  no longer stops the planner (F600).** A draw past the year 9999 did.
- **An idle browser that a request has just taken stays open (F623).** Idle
  browsers are closed one after the other, and one that was taken in the
  meantime was closed under its request.
- **A proxy list that was cut on its way is not taken for a whole one
  (F639).** It was, where its server names a transfer coding other than
  `chunked`. A source that answers `429` and asks for a very short wait is
  asked again at its own rate, and a wrong country in `list_url.sources` is
  named with its entry and field.
- **The log names no proxy address that a provider replaced one with, and of
  the echo, the geo lookup and the lookup of the host's own address it names
  the hosts only (F640).** The error of a failed lookup names no URL.
- **A job that ends well after its key was disabled names no error (F608).**
  It said `key_disabled`, which is there only where something was stopped
  now.
- **A job does not go on in a session that was opened again under its id
  (F607).** What it has not read yet fails with `session_not_found`, as
  after any end of its session, and it does not keep the new one in use.
- **A crawl that another server took up counts a link for the right page
  (F593).** A later link to a redirect's end could be counted for the wrong
  one of two pages that led there, and a page at the edge of `max_depth`
  stayed unread.
- **`kage_job_items_total` counts the items that ended as they waited
  (F591),** at a cancel, a deadline or a disabled key, as the job's own
  counters do. It rises by all of them at once when a large job is
  cancelled. The first step of a flow keeps its `started_at` once the flow
  has ended.
- **`kage job end-flows` that fails on the way names the flows it ended
  until then (F592),** in what it prints and in the audit event
  `jobs.end_flows` with the outcome `failure`. The next run ends the flow it
  was cut at with `backup_restored` too.
- **A webhook receiver's other events do not wait for one that is over
  (F602).** A `410` for one event, or one that was given up, held them up,
  for as long as 2 h 8 min. The next one is tried at once or after some 30
  s.
- **A receiver's `Retry-After` is honoured when it is a date, too (F601).**
  And `webhook.deliveries` says when each event was last attempted:
  `last_attempt_at` (F603).
- **The result of a fetch that was answered `500` says so (F606).** `GET
  /v1/results/{id}` was `202` for an hour. It is `provider_error` with the
  reason `internal` now.
- **`/readyz` answers within three seconds when the database is away
  (F616).**
- **A database with tables of Kage's names but no record of its migrations
  is refused in words (F588),** by `migrate` and by every command that
  checks it. Nothing is changed in it.
- **Bandwidth counts and health events are deleted (F595)** after
  `server.audit_retention_days` (400), but not while the budget's term or
  `personas.upgrade_backup_days` still needs them. They only grew.
- **The documents say more about what is not done twice.** A flow in a
  session is never tried again by itself, whatever ended it and whatever
  `max_retries` says, and its result has the reason that stopped it, not
  `flow_acted`: look at the page before you send it again (F584). Chrome may
  send a form a second time by itself where the site closes the connection
  without an answer (F611). And `docs/runbooks/api.md` names every member
  that a refusal's body can have (F604).
- **In Chrome a flow's click no longer goes to a question or a window of the
  browser's own (F636, F637).** Chrome's question whether a site may send
  messages or know the place, and its window for a passkey, lie over the
  page. A step's click went to them and said `ok`; at the wrong place it
  answered the question. The persona closes them with Escape after a short
  look and then clicks. Where something still lies there, as "Save card?",
  the step fails with `a window or a question of the browser's own lies over
  …`.
- **Firefox prints a page beside a window that opens in the last moment
  (F665).** A window that came just after Kage had seen the page in front
  could still take the keys that print it, and the PDF was missing after 18
  seconds. The page is put in front of that window too now before they are
  pressed.
- **A `POST` without a body says so as browsers do (F663, F667).** It had no
  `Content-Length: 0` over HTTP/1.1, at levels 0 and 1. At level 1 a
  navigation with `POST` and no body goes out as a form without fields does,
  with `Origin` (where the request has a `Referer`) and `Content-Type:
  application/x-www-form-urlencoded`; a `Content-Type` of the request's own
  is kept. The order of the headers of a form's `POST` follows Kage's own
  captures of both browsers.
- **Work that is sent before a fitting persona was made waits for it
  (F659).** A batch ended `failed` within moments and a fetch got
  `no_persona` without a `retry_at`: on a first start, while one engine's
  sidecar was away, or just after a persona was retired. A job waits now,
  and a fetch is told when to ask again. Where no persona could ever fit,
  the work still ends at once.
- **After a change of `egress.mode` new sessions go only to personas of the
  mode in force, and `/readyz` counts only those (F648).** A session could
  get a persona of the other mode, and every fetch in it ended `no_persona`.
  One that is still open on such a persona has ended (`404
  session_not_found`): open it again.
- **The browser of a persona that is retired or regenerated during a page is
  closed as soon as that page is over (F649).** It stayed open for up to
  `scheduler.context_idle` (5 minutes), beside the new persona on the same
  address. The new one sends nothing until that browser is closed. This
  holds for `kage persona retire` and `regenerate` beside a running server
  as well: the server closes the browser when the new persona is first used,
  or within a minute. A request waits `browser.timeout` for that at most and
  ends `context_busy` then, which counts against no site and no proxy.
- **A persona is no longer retired because proxies changed addresses among
  themselves (F651),** as over a restart. A proxy was marked
  `proxy_exit_shared` by the address an older one had at its last probe. The
  older one is probed again first now.
- **A refused proxy replacement is asked for again after a pause, and said
  once (F657).** Kage asked the provider again every ten seconds and raised
  `replacement_failed` each time. It waits `proxies.backoff_base` at first
  now and twice as long after each failure, up to `proxies.backoff_cap`. The
  alert is not repeated until the proxy has answered or was replaced.
- **`pool_capacity_low` is raised once per shortage (F653).** It came again
  each time a dead proxy's backoff ended. It counts proxies as
  `kage_proxy_state` does now, so one that shares an older proxy's exit
  address counts as unusable too.
- **A webhook event that Kage itself cannot send no longer holds up the
  others (F656).** After a change of the master key, old events with a
  secret that cannot be read counted as failures of their receiver, and new
  events to it waited longer and longer.
- **A request that waited for an equal one and got its answer costs no page
  of the key's day (F660).** It did until the server started again. It is
  counted while it waits.
- **A sitemap that is named with and without a `#fragment` is asked for once
  (F661).** With `use_sitemaps`, `/sitemap.xml` is listed as `not_read`
  where the files a crawl names take all `crawl.max_sitemaps` places of the
  site; it was missing from the list.
- **The request of a page that failed inside Kage while its job was
  cancelled or past its deadline is ended (F662)** at the job's next claim,
  where the database cannot end it at once. It stayed open for good.
- **A second stop signal no longer cuts a sidecar's stop short (F650).** It
  ended the process at once, while browsers could still be writing their
  profiles.
- **`docker compose up --wait` ends well with the profile `echo` (F652).**
  The echo had no health check, which Compose takes for a failure. It has
  one now, `kage echo healthcheck`.
- **A persona that waits for a self-test can take it (F682).** One that
  cools after a failed self-test, or because its address moved to another
  country, was refused its own test by Kage's forwarder, so it never came
  back by itself.
- **A page whose persona is retired or regenerated while it is read ends as
  it would have (F674).** The persona may still open the connections that
  page needs. They were refused, so the page missed what it had not loaded
  yet, or a redirect to another host failed and counted against the site.
  The next persona of the proxy waits for a level 1 request that is under
  way too. A page that fails because its persona's proxy went into backoff
  meanwhile ends `provider_error` with the reason `persona_gone`, with
  nothing against the site.
- **With the artifacts volume full or not writable, a result names each part
  that could not be stored in `missing`, as `not_kept` (F673).** Such a page
  was `ok` with nothing missing, and the next call got it from the cache
  without its body; it stays out of the cache now. A screenshot or a PDF
  that the sidecar cannot write costs that file and not the page.
  `missing[].what` can now be `xhr`.
- **In Firefox a tab that opens late no longer takes the typing's focus for
  good (F668).** The step went on to fail with `a tab the page opened stays
  in front of the flow's page`; now the persona comes back to its page and
  types on.
- **A page without a doctype scrolls (F684).** Where such a page places its
  content absolutely, a flow's `scroll` said `ok` and a visit counted as
  read, though the page had not moved. In Firefox a consent dialog at the
  foot of a short one was not answered.
- **In Firefox a flow waits for an element of a slow page as long as its step
  has (F687).** A `wait_for` with a `selector` failed ten seconds after the
  click that led to the page, whatever its `timeout_ms`. In Chrome it did
  not.
- **A stored extraction is read back whole (F686),** by its result's id, by
  its request and in a job's items, however a page builds its structured
  data.
- **Ctrl-C or `SIGTERM` in `kage fetch` ends the request and closes its
  browser (F675).** The request ends as `interrupted` or `shutting_down`,
  the audit event is written, and the browser is closed once its page is
  over. A second one leaves at once with exit code 130. The browser stayed
  open for minutes, and the persona answered `context_conflict` until then.
- **`POST /v1/fetch` answers `503 unavailable`, not `500 internal`, when the
  database goes away while the fetch's sites are looked up (F683).** Nothing
  was asked of the site, nothing is stored, and the page is not counted
  against the key's day.
- **`scripts/dev-secrets.sh` fills a key that stands in `deploy/.env`
  without a value (F679),** as in a copy of `deploy/.env.example`. It left
  it empty and said that all was there.
- **A variable below a section that no longer exists, as
  `KAGE__ROBOTS__TTL`, is named in the refusal (F677).** The message named
  nothing, or blamed `kage.yaml`.

## [2.2.1] - 2026-12-25

2.2.1 is a patch of 2.2.0, and everyone who runs 2.2.0 should take it. A page
with very large bodies takes far less memory in the sidecars. What a
result lacks because of that is listed below. There is no migration and no new
setting. The sidecars, the Firefox image among them, are built or pulled again
together with `kage`.

### Fixed

- **A Firefox persona's page with a very large body no longer takes
  gigabytes of memory.** A response that is small as sent and large once
  unpacked was unpacked whole, inside the browser, before it was cut: 100 MB
  took 2.7 GB, and could end every browser of the sidecar. It is now read
  from the browser's cache, no further than `max_body_bytes` or
  `xhr.max_bytes`. What is lost: a body above 16 MB unpacked, or of a size
  the browser does not tell for certain (a worker's request is one), that
  the cache does not hold, as the answer to a `POST` or one with
  `Cache-Control: no-store`, or holds in an entry that may be another
  answer's; and one whose size or turn did not come in time. It was in the
  result before, cut where it was too long, and now is not
  (`raw_body: null`, or `bytes: null` for a script's answer); the
  sidecar's log says so. The page and everything else of the result are as
  before.
- **A Firefox persona's result has the beginning of a body of more than 10
  MiB as sent (F334).** It was null and nothing said so. It is now read from
  the browser's cache and cut at the request's limit. It stays null, with a
  warning in the sidecar's log, where the cache does not hold it: the answer
  to a `POST`, one with `Cache-Control: no-store`, one of more than some 45
  MB. For a Chrome persona a page's body above some 16 MB unpacked, and a
  script's answer above some 20 MB, stay null; the API's description says so.
- **One browser cannot take the memory of the others while it reads a body
  (Firefox).** A browser that takes over 1 GB more than the body it reads
  can need is ended. Its running request fails with `provider_error`; one with
  a retry left is tried again by another persona, which gets the page, without
  that body where its size is not certain. A flow that was in one of its steps
  is not tried again, as before. No other browser is touched, and neither the
  site nor the persona is blamed.
- **Large messages of several browsers at the same time no longer add up
  without end.** One message was limited to 192 MiB, but every browser of a
  sidecar could have one under way. Once they have 192 MB together, only the
  longest is read on, in either engine, and the others wait for it; nothing
  is lost.
- **A page gets no file of the Chromium sidecar's container.** While a
  persona clicked on a page, in a flow or to answer a consent dialog by
  hand, the page could be given a file from the container, which holds the
  personas' profiles and the token shared with Kage. The browser's window
  for choosing a file is now closed as a person closes it, and the flow goes
  on. Firefox personas were not affected.
- **The Chromium sidecar's image starts no other program for a link.** A
  page could have a second, plain browser started in the container, without
  the persona's proxy.

The last two were left out of the changelog of the tag itself, and are named
in the release's notes.

## [2.2.0] - 2026-12-23

2.2.0 adds level 1 for Firefox personas, a persona's answer to a site's
consent dialog (a refusal by default), a notice when a site is asked for
more than a day's reading, `kage cookies` and a retention for the audit
trail, and has the fixes since 2.1.0. The store gains migrations 0023 and
0024. Three things to know before an upgrade: a caller's `Authorization`
is refused above level 0; the first start deletes audit events older than
`server.audit_retention_days` (400 days); and the sidecars, the Firefox
image among them, are built or pulled again together with `kage`.

### Added

- **The API says when you ask a site for more than a day's reading (F87).**
  The answer that accepts a fetch, a batch, a flow or a crawl has
  `advisories` when a site is asked for more pages, with those the key
  read there today and those of its own that still wait, than the visitors
  in force read there in a day at their daily caps. Each names the site,
  those pages, the visitors, the pages one of them reads in a day, how many
  days of their reading the pages are at those caps, what would change it,
  and whether the job's deadline or its session ends it first, with the
  pages that are then left. It measures the cap in force, not whether it is
  a person's: under `fast` the first notice comes at the 5001st page.
  Nothing is refused and nothing is fetched differently: the daily cap
  stays a default the caller may replace. The member is absent when there
  is nothing to say (spec §16.7).
  **Going back to an earlier release:** 2.1.0 and earlier do not start on
  this release's schema, so the only way back is the backup taken before
  the upgrade: see `fetching.md`, "Upgrading Kage".
- **Level 1 for Firefox personas (D55, ADR 0017).** `level: 1` (and
  `kage fetch --level 1`) is served by a Firefox persona's own http
  client. It runs on `firefox_156`, a profile Kage builds from wreq-util's
  `firefox_151`, with the cipher suites and key exchange groups that
  Camoufox 156 sends, in its order. Its JA4, `ClientHello` lists, HTTP/2
  fingerprint and navigation headers with their values equal Kage's own
  capture of the shipped browser. The fingerprint gate proves this on
  every PR. Chrome 155 personas stay browser-only: no published TLS
  library sends Chrome's ML-DSA signature algorithms and trust anchors
  extension. A level-1 request that only Chrome personas may serve
  (`persona.engines: [chromium]`, `--engine chromium`, or a site policy
  that allows only Chromium) is refused with `422 level_unavailable` and
  `level_one_engines`. `kage config check` lists the engines that have
  level 1 under `egress.level_one_engines`, `http.level_one_engines` and
  `http.engines.<engine>.level_one`. Firefox personas stored without a
  profile get `firefox_156` when `kage serve` next starts, with no
  migration, and the event `persona_http_profile_gained` records it. A
  persona of an older build therefore starts sending level-1 traffic with
  the Firefox 156 wire fingerprint once a caller asks for level 1, and the
  health probes of its proxy use that profile from then on, with no
  caller at all. A level-1 request that only browser-only personas could
  serve (one pinned to a Chrome persona, or where every persona of the
  engines it allows is Chrome's) ends with the reason `level_unavailable`
  rather than `no_persona`, and is not retried. The http path refuses a
  persona whose `User-Agent` names another major than its profile
  presents.
- **BoringSSL is built with one patch of Kage's (ADR 0022).** Firefox pads
  its GREASE `encrypted_client_hello` to 240 bytes on every connection;
  BoringSSL draws one of four lengths, and wreq has no option for it. The
  patch pads it for the Firefox profiles and leaves Chrome's random.
  Building Kage from source now needs the tree that
  `scripts/boringssl-source.sh` derives from the pinned btls-sys tarball:
  `just` recipes and the image build derive it, and a plain `cargo build`
  without it fails and says what to run. `cargo-deny` and `cargo-audit`
  cannot see the patch; `docs/versions.md` records its hash and the SBOM
  lists it.
- **The fingerprint echo records key shares, and a browser capture the
  `ClientHello`'s lists.** The echo's `tls.key_shares` holds the groups
  of the client's key shares, in order. `just capture-browser-fingerprint`
  writes `tls`: the cipher suites, extensions, groups, signature
  algorithms, key share groups and ALPN protocols in the order sent,
  GREASE left out. A verified major's capture must hold it.

- **`kage cookies list|clear` (F8).** The operator lists the http path's
  cookie jars (every jar, one proxy's, a domain and its subdomains, or
  both) and clears them by proxy, by domain or both. A value is printed
  only with `--show-values`, which writes an audit event; a clear writes
  one too, and neither holds a value. A clear refuses while a server runs
  on the database, since a running server would write the jar back: stop
  it, clear, and start it again. A browser's cookies are in the persona's
  profile and are not these commands'.

- **The audit trail has a retention (F227).** `server.audit_retention_days`
  (400 unless set, 1 to 3650) says how long an event of `audit_events` is
  kept; the retention job deletes older ones at start and every
  `artifacts.sweep_interval`, 10 000 rows a statement. Since every
  limiter refusal of an admin call is on the trail, an abused key's
  refusals grew it without end; the API runbook said to prune it by hand.
  A trail older than the retention goes at the first sweep after the
  upgrade: export it first if it must be kept (`docs/runbooks/api.md`).
- **A persona answers a site's consent dialog, refusing by default
  (F89).** At level 3 and on its warm-up visits a persona looks for a
  cookie or consent dialog once
  the page has loaded, before it starts reading, and answers it by hand:
  a short pause, the pointer to the control, a click, as every other
  click it makes; never a script click, never a change to the page. It
  refuses everything that is not essential unless the site's policy says
  `consent: accept`; `consent: leave` looks for none, as before. Where a
  dialog shows no refusal on its first layer, the persona opens its
  settings and clicks a plain "Reject all" there, or a "Save" whose
  choices are all off; it never turns a choice, and with neither it
  leaves the dialog. The site
  keeps the answer in the persona's profile, so the next visit sees no
  dialog. The recognisers are a new, optional policy file,
  `policies/consent-dialogs.yaml` (OneTrust, Didomi, Usercentrics,
  Cookiebot, CookieYes, Complianz, iubenda and Quantcast, and a fallback
  by what the buttons say in six languages), reloaded like the others. A
  result says what was seen and answered, and on which layer, in
  `behavior.consent`, and
  `kage_consent_dialogs_total{engine,platform,outcome,layer}` counts it. The
  sidecar contract is 1.10.0 (an addition); Kage and its sidecars are
  upgraded together as always. A sidecar of 2.1.0 refuses every level 3
  page and warm-up visit that may answer a dialog, and `/readyz` does not
  show it: build the Firefox image, which is not published, with the
  upgrade (`fetching.md`, "Upgrading Kage"). A policy directory of your
  own needs a copy of the new file, or no dialog is answered. A page
  without a dialog is visited as
  before. Still visits (level 2) and flows answer nothing; dialogs in
  frames are not seen ([ADR
  0018](docs/adr/0018-consent-dialogs-answered-by-hand.md), D56).

### Changed

- **`extract.truncated` has a new value, `extract_size`**: what is
  extracted reached the most an extraction holds.
  **Going back to an earlier release:** it does not know the value and
  answers `extract: null` for a stored result that has it.
- **A parse stops once its tree outgrows the page**: when it holds more
  nodes, or more attributes, than the page has bytes (a hundred thousand in
  a shorter page). `extract.truncated: "parse_time"` says so, as for a
  parse that has had its time.
- **A table's short rows stay short in markdown.** The header is as wide as
  the widest row, as before; a shorter row is no longer filled up with empty
  cells, which GFM allows and every reader of it shows the same.
- **A heading in a heading is a part of it.** It is listed once, with the
  heading around it, and leaves no `#` inside the title.
- **Tables and inline marks nest sixteen deep in markdown**, as quotes and
  lists do; what is deeper is written as the text it holds.
- **A page's texts are read up to a length each.** A result's `title` is
  the document's title up to its first 8192 characters, and a log entry in
  `console` has at most 8192 characters of text and of address; `console`
  lists the newest entries, up to 8,000,000 characters together. `dom_html`
  and `dom_truncated` are what they were: a document longer than
  `max_body_bytes` is now cut in the page, so that only the part that is
  kept is read, and a long one is read in several parts of one moment.
  `links` ends at 8,000,000 characters together, which `links_truncated`
  says. The self-test reads a table's first 32 cells of a row, 1000
  characters of each, and a report of up to a million characters.
- **A page's captured responses are read as far as they are kept.** Once a
  page has `max_responses` of them, the bodies of the later ones are not
  read any more; they are counted in `xhr_dropped` as before. All bodies of
  one page have at most 64,000,000 bytes together, and so have those of
  all the pages a flow left, the latest first: what is over is cut and
  says `truncated`. The addresses in `xhr` are named up to their first
  8192 characters, and `script_hosts` those of a page's first 4000 scripts.
- **One message from a browser to the sidecar has a limit.** It is 64 MiB
  for what the browser tells by itself, and 192 MiB for the answer to a
  command: a picture, a PDF, a response's body. A browser that writes a
  longer one is replaced, like one that ended of itself: its running
  request gets the error it gets then, and the next one starts the browser
  again on the same profile. The sidecar logs one warning, with the persona
  and the number of bytes. A Firefox that ended is now replaced before the
  next request, as Chrome is.
- **A page whose tab closed while it was read is reported as
  `aborted`.** The answer named no error and had an empty document before.
  This holds for a tab that closed by itself and for one that went with its
  browser.
- **Refusals made before the scheduler is asked are counted (F67).**
  `kage_scheduler_refusals_total` now has level 0's
  `plain_exit_unavailable`, an enforced `robots.txt` that cannot be had,
  `robots_unavailable`, a session's persona that is the site's scout,
  `session_persona_conflict`, and what a server that stops turns away,
  `shutting_down`. These series stood at 0 whatever happened. A
  caller's request is counted once, with the reason of the first refusal
  it met: a job's page that is put off again is not counted again, and a
  scout's own request for a site's `robots.txt` is not counted, only the
  caller's page it was asked for.
- **The OpenAPI document says which members of an answer are always there
  (F76).** 119 members that are always sent, `null` when there is nothing,
  were optional in it, so a generated client had to ask whether they were
  missing. They are required now, as the server has always sent them.
  What the server answers and what a request may leave out are unchanged. A
  client generated from the new document may need its own test data
  completed.
- **The shipped warm-up list is lighter (F83).** A new persona no longer
  visits Wikipedia's `Special:Random`, which Wikipedia's `robots.txt`
  disallows, nor the weather services of Italy (about 40 MB a visit in the
  first field round) and Austria (about 14 MB); every page left costs 7 MB
  at most. A persona still makes 6 to 10 visits at the same times: Italian
  and Austrian ones now choose among three sites, ones of a country with no
  entry of its own go by turns between Wikipedia and OpenStreetMap. A
  persona whose warm-up is under way goes on with the new list. A list set
  in `personas.warmup.sites` is used as it is. Upgrading: a configuration
  copied from an earlier `deploy/kage.example.yaml` sets that list, the old
  one: take out `https://{language}.wikipedia.org/wiki/Special:Random`,
  `https://www.geosphere.at/` and `https://www.meteoam.it/`, or the whole
  `sites` key to have the shipped list.
- **A persona no longer leaves a page it fetched sooner than the site's
  `min_dwell` (F59).** The floor (2 s unless a policy says otherwise) bounded
  the dwell a request asked for, level 2's and a flow's, but not the one a
  persona draws for itself on a fetched page: 19 of the first field round's
  439 dwells were under it, the shortest 0.6 s. Kage now draws that dwell,
  around the same habit the persona has had since it was made, and draws again
  what is below the floor or above the cap of 45 s, so nothing piles up at
  either (until now what went over the cap was exactly 45 s). Under a floor
  above 3 s every persona's median moves up by as much as one and a half times
  the floor is more than 4.5 s, the shortest a persona has, so each keeps a
  median of its own (7.5 to 11.1 s at a floor of 5 s, 22.5 to 26.1 s at 15 s);
  the cap is then three times the floor. A floor of up to 3 s, the default
  among them, leaves the habit as it is. The sidecar is asked for a `fixed`
  dwell of the drawn length; nothing in its contract changes, and a result
  says what was dwelt as before. Warm-up visits still dwell as the engine
  draws, with no floor.
- **Firefox's `Accept-Language` follows Firefox's own rule from 147 on.**
  Firefox 147 and later weight a persona's languages as Chrome does
  (`de,en-US;q=0.9,en;q=0.8`). The http path wrote Firefox's earlier
  even spread (`q=0.7`, `0.3`). This moves the header of the wreq-util
  profiles `firefox_147` to `firefox_151` as well; no engine of this
  release runs those majors.

### Fixed

- **A request asks for at most five `robots.txt` files because of where its
  redirects led (F53).** Files known already and that of the address asked
  for do not count. Beyond that `report` asks for no more, and the result's
  `robots` names the first address nobody asked about; `enforce` ends the
  request `robots_unavailable`, a job's page too, which does not wait.
- **A Firefox persona's browser no longer gets old cookies back.** Before
  every page at level 2 or 3 the persona's http jar was put into its
  browser, though it only held a copy of the browser's own cookies: one the
  site had renewed or deleted since came back as it had been, where nobody
  had asked for level 1 too. The browser is now given only what a response
  at level 1 stored, deleted or let expire, and only while it still holds
  the cookie level 1 went on from; otherwise its own stands. An export
  replaces what the jar holds for the origin. Migration 0024 adds the table
  `http_cookie_changes`; jars written before it hand nothing over until
  level 1 changes a cookie. A deletion reaches the browser as an imported
  cookie that has expired (contract 1.11.0). A sidecar of 2.1.0 or older
  refuses that one cookie and takes the others: upgrade the sidecars with
  kage, as ever.
- **A caller's `Authorization` is refused above level 0.** Level 1 took it
  and sent it to every site a redirect led to, though a caller's own
  credential is sent at level 0 only and never across origins (D50). It is
  now refused like `Cookie` (`422 header_denied`, naming the header and
  level 0), for fetches, sessions, jobs and crawls. Behind that check, a
  level-1 redirect to another origin takes along only headers known to
  carry no credential: `X-Api-Key`, and any name Kage does not know, stays
  with the origin it was given for. `http` and `https` of one host, and a
  host and its `www.`, are different origins: ask for the final address.
- **A crawl's headers stay with the origins of its seeds (F306).** The
  `headers` of a crawl's `defaults` went to every page it found, so a link
  or a sitemap took a caller's `X-Api-Key` to another port of the host,
  another host of the site and, with `same_site_only: false`, to other
  sites. A page whose origin is no seed's now gets only the headers known to
  carry no credential, the ones a level-1 redirect takes to another origin.
  That leaves out a `User-Agent` or an `Accept-Language` of the caller's own
  at level 0 too. `http` and
  `https` of one host, and a host and its `www.`, are different origins:
  name the final address as the seed. The items of a batch name their own
  addresses and have `defaults.headers` as before. The runbook now says that
  the values of such headers are kept readable with the request and the job.
- **A persona opens although its first virtual display is slow to start
  (F296).** The first X server on a machine reads some 180 MB from the disk,
  nearly all of it Mesa and LLVM; where that took longer than 10 seconds the
  request ended `browser_launch_failed`. Such a server is now
  ended and one more started on another number, which finds in memory what
  the first one read: 20 seconds at most for both. The error says how far a
  server came (lock, socket, answer) and its last line. A server that was
  killed no longer leaves files behind that kept its number from being used
  again. One that is missing or ends with an error fails at once, as before.
- **The classifier looks for each closing tag once.** What it counts is
  unchanged.
- **A window a page opens at a size of its own no longer takes a Firefox
  flow's typed text (F281).** Such a window opens at the screen's corner,
  above the page, and with no window manager on the persona's display
  nothing put it behind the page again: the flow's click and keys went
  into it while every step said `ok`. The persona's window is now raised
  and given the focus as it goes back to its page, as a window manager
  does, and the text reaches the page, as in Chrome.
- **Firefox's keyboard focus goes to the open tab's own window (F271).**
  It went to the largest window shown, which could be a window just
  closing or a second one a page opened. The engine now knows the window
  of the open tab, and each attempt is bounded in time, the connection to
  the display included; none ever fails a launch or a request.
- **A page's declared charset is found in one pass, and a large body is
  decoded and judged off the server's async threads.** What a page is read
  as is unchanged.
- **A Firefox persona's page is as large on every start (F279).** Firefox
  showed its bar that offers the tabs of the session before once, on a
  profile's second start, and the page was 50 pixels lower then. The bar
  is never shown now, and the page area is a stock Firefox's at the
  window's size on every start.
- **A crawl lists up to 1000 of a site's sitemap files that it does not
  read.** Those are the files an index names beyond `crawl.max_sitemaps`,
  in the state `not_read`. The limit counts every file that an index or a
  `robots.txt` names, and a file whose address is longer than a request may
  name is not listed.
- **A Firefox flow whose page never came ends as a timeout, as in
  Chrome (F235).** A click that sent the tab where nothing answers left
  Firefox's flow `ok` with the page from before the click, and the dead
  site was never paused for Firefox personas. A flow's reads for its
  result (`assert`, `wait_for` an element or a loaded address, `extract`,
  `screenshot`, `pdf` and the final page) now wait in Firefox until that
  address answers, as Chrome's do, and fail as its address's timeout.
  What acts on the page is not held: what the site sees does not change,
  though a step after such a read acts as late as it does in Chrome.
- **A `wait_for` on the browser's error page fails at once (F273),** as
  `navigation_failed` naming the address it could not load, in place of
  waiting out its time; and a read that waits for the tab's next document
  waits no longer than the request's own time across every navigation of
  its page, outside a flow too. Where Firefox keeps the page, as it does
  when a link redirects to an app (`whatsapp:`, `tel:`), to `file:` or to
  a blocked port, the flow goes on with that page, as in Chrome (F300).
- **A Firefox page whose body stalls costs its request no more than its
  own time (F276).** Camoufox tells an answer's protocol, and gives its
  body, only once the whole body is there; that wait ran up to the read
  limit, 10 s, past the request's time, and the page could then load.
  The raw body of a page whose time ran out waits 0.25 s in Chrome too.
- **A caller who hangs up on a navigation or a self-test is seen
  (F277).** What such an operation leaves loading is stopped as it ends,
  as for a flow whose caller went away, not let run for up to 10 s.
- **The address a flow's step timed out on is the one named (F265),**
  not where the page sent the tab after it, still unanswered: Kage books
  the timeout to the address that ran out.
- **Firefox keeps the body of a revalidated page at an IPv6 address
  too (F226).** The engine reads such a body from the persona's own HTTP
  cache, by the key Firefox writes for it; an IPv6 literal's key was
  spelled otherwise, so its `raw_body` was null. Every other form of
  host was already keyed as Camoufox 156 keys it, as measured.
- **Firefox's composed letters are measured against stock Firefox
  (F228).** Stock Firefox 156.0.1 and the bare Camoufox build, typed into
  with `xdotool` on the German, French and Canadian French layouts, on
  Ubuntu's GTK and the image's Debian one, give a page the same events
  for a dead key and its letter, composition events included, and Kage's
  Firefox gives the same: `Dead`, a composition showing the accent, the
  letter's key as the plain letter ending it, the letter inserted as
  text. The fixture's input recorder now hears composition events, and
  the parity suite asserts every key press, composition and input event
  of each composition on the German layout in both engines (spec §10.4).
  Nothing a page sees changed; what was fixed is the test, which checked
  three key presses.
- **Where a redirect leads is checked by `robots.txt` and a crawl's `deny`
  patterns too (F53).** Only the address asked for was: a redirect to a page
  the site's enforced file disallows, or a crawl's `deny` names, was read,
  returned, and its links followed. Levels 0 and 1 now do not ask for such an
  address. A browser follows redirects by itself and is not intercepted, so
  its page is judged once it is there and dropped. The request ends
  `robots_denied`, or `provider_error` with the new reason `redirect_denied`
  for a `deny` pattern, with the address as its `final_url`. Each address is
  judged under the policy of its own site; under `report` the page is kept and
  the result says what the file says. `robots` in a result has a new member
  `url`, there when the verdict is about another address than the one asked
  for (a redirect's, or a flow's). Where an enforced file of the other site is
  not known yet, the site's scout asks for it first: at levels 0 and 1 the
  first attempt ends `robots_denied`, `robots_unavailable`, and the next one
  follows the redirect and spends no retry, so the first address is asked
  twice. A `POST` is not sent twice, also by a job, which does not wait for
  the file, or after a restart: it ends at once. A persona is never led to a
  page of a site whose `robots.txt` scout it is (D46): at level 1 the attempt
  stops at the redirect (`provider_error`, the new reason `redirect_scout`)
  and another persona makes it, and a session's request ends
  `session_persona_conflict`; a browser cannot be stopped, and the persona it
  took there is that site's scout no more. The scouts of every site a
  request's redirects reached make none of its later attempts, and an attempt
  stopped at a redirect is no half-open breaker's trial. An attempt stores the
  addresses it went through (`attempts.redirects`, migration 0023), and a job
  taken up again judges each of them before it asks anything. Flows report as
  before and are not refused for a redirect. A request's own `robots` is held
  against the policy of the site a redirect leads to as well
  (`robots_enforced`, `robots_ignored`). Where every site on the way has
  `robots: ignore`, the default, and a crawl has no `deny`, the scout's rule
  still holds: a site may have a scout under `ignore` too, whose proxy its
  level 0 traffic leaves by (spec §25). A level 1 persona is then not led to
  its site, and a persona that went there by a redirect has read it, which
  counts as a page of its day there. Nothing else changes for such sites.
- **A page whose renderer crashes ends its own request only (F146).** In
  Chrome such a page could stop the whole sidecar: every persona of it
  failed until the watchdog restarted it, once per attempt. Now its request
  fails alone and no other persona notices. Most such requests end
  `navigation_failed`. One whose crash comes as the load starts can end
  `aborted`. One whose crash comes as its tab opens ends `internal`, and
  the context is opened again. A flow's wait for an element still runs to
  its step's limit. The persona's next request gets a fresh tab. Where
  Chrome ended with the page, the request ends then and the next one gets
  a fresh browser. The driver's package is unchanged: the engine wraps two
  of its private methods while it runs (ADR 0016).
- **A key pressed again waits for its own release, modifiers too (F270).**
  `A`, `b`, `C` pressed `Shift` again 5 to 15 ms after it came up, and two
  separate presses of `A` and `B` as it came up; `a` then `A` counted as
  two keys (a key interval, no wait for the key's release). `Shift` and
  `AltGr` now go down again no sooner than 15 ms after their release, a
  key is the same with or without its modifiers (a finger's repeat, 140 to
  300 ms), and any key two presses share waits for its own release. The
  key interval is drawn inside its 60 to 220 ms rather than clamped onto
  them, as the repeat and the hand's way to the keyboard are since the
  review of #115. The plan of a text and the later draws of a flow moved
  for a hand whose draws reach a bound or whose text has such a modifier;
  the motor profile and its id are unchanged (spec §10.4).
- **A text with more letters its layout lacks than spare keys is typed
  with whole holds (F229).** Past the twelve spare keys, each further
  letter (Cyrillic on the German layout, say) was lent a key at its
  press, which took the keyboard's change out of its hold: held 0 to
  1 ms, 0 to 13 ms after the key before it. The text's own keys are now
  lent again while it is typed, each to the letter needed next, well
  before its press; every letter was held 67 ms or more, 61 to 180 ms
  after the key before (spec §10.4). A text left with few spare keys
  (another typing holds them) can still lose up to 60 ms of a hold.

- **An empty `domains.yaml` changes nothing on a reload (F127).** A
  writer that truncates the file before it writes, or a file left with
  comments alone, dropped every domain's floor and lock at the next
  reload, without an alert; the two other policy files refuse an empty
  file. Such a reload is refused now, with the `policy_reload_failed`
  alert and `422` from `POST /v1/admin/policies/reload`, and the policy in
  force stays. At start an empty file is still the built-in defaults, and
  while those are in force an empty file keeps no reload of the other
  files; `domains: {}` clears every entry.

- **An emptied `consent-dialogs.yaml` changes nothing on a reload (F311).**
  Left with nothing, comments alone or `null`, the file turned every
  answer to a consent dialog off without an alert. While recognisers are
  in force such a reload is refused now, as F127 has it for
  `domains.yaml`; `{}` clears them, and so does deleting the file.

- **The stop for the lock ends as soon as its work is done, and a lock lost
  during a stop is heard (F267).** A server that lost its database's lock
  took the whole 8 s of the stop's first part: sqlx's test of an idle
  connection did not hear the fence and waited out
  `database.connect_timeout`. The fence now ends that test at once, and
  an idle connection is still tested before it is lent. A server that
  was already stopping at a signal when it lost the lock now stops for
  the lock, until its browsers are closed: the pages of a wind-down under
  way are cut at once and the 20 s bound and its watchdog hold. A request whose API key, or a new
  session whose site's scout, could not be looked up because the database
  was out of reach answers `503 unavailable` instead of `500 internal`.

- **A page that is itself a server error is its own site's (F236).** When
  such a page then sent its tab on to an address that never answered,
  the server error was booked to that address and could pause it instead
  of the site that failed. The OpenAPI document now says that the
  operator's `http.max_body_bytes` caps a request's `max_body_bytes`.

- **An upgrade's index build and the writes it holds (F269).** 2.1.0's
  migration 0021 builds an index on `jobs` that holds writes to the table
  while it is built: 0.35 s per million jobs from an SSD, measured. The
  upgrade runbook says so and when to stop `kage` first; 0021 is kept as
  shipped. A test of the store now fails for a later migration that
  builds an index on a table in use without `CONCURRENTLY`.

- **An address a browser's page only wrote into its address bar is no
  longer judged as one it was led to (F53).** A page whose script moved its
  address with `history.pushState` to a path its site's enforced
  `robots.txt` disallows was dropped, `robots_denied`, though the browser had
  asked the site for nothing there; and of a chain of pages a script or a
  `meta` refresh sent the tab through, only the last one was judged. The
  sidecar now names every document its tab went through (`documents` of a
  page result, contract 1.11.0), and Kage judges each of them and every
  redirect, and not an address a script only wrote. One that never answered
  (still under way, broken off by the page, or refused by its host) is
  judged by `deny` and a `robots.txt` that is held; nobody asks for its
  file. The check that keeps a browser out of private networks reads the
  documents too, but for a link to an app (`tel:`, `whatsapp:`). With
  `security.resolve_on_host`, a browser's page is no longer `ssrf_denied`
  because a script or a redirect sent its tab to a name that does not
  resolve. The address shown is still judged in three cases: a sidecar of
  before 1.11.0 names no documents (one of before 1.10.0 refuses most
  level 3 pages altogether), a list can be cut (more than 64
  documents, an address that is too long, or a page that moved on while it
  was read), and the attempt of a job's page that is taken up again does not
  store who wrote the address.
- **A crawl's reader no longer asks for such an address by going back
  (F53).** Where the browser kept nothing of a page, going back to it asks
  the site for the address its script wrote last. A crawl now types the next
  address instead of going back over one that `deny` names or an enforced
  `robots.txt` disallows, and a page sent again after an attempt in a
  browser is typed too. After a page that took a second attempt, or was put
  off after its first, the crawl no longer relies on what it knew of the tab:
  it types the next address and goes back only over pages read since. It does
  the same where the persona did not find the page of a link where the crawl
  had it in the tab, and after a page that sent the tab on by itself. The
  browser is told exactly how many entries to go back, where it was told
  `crawl.back_limit`.
- **A page that sends its tab to an address longer than 8192 characters no
  longer fails as `internal`.** The sidecar named the address in
  `unanswered_url`, which takes no longer one, and refused its own answer; a
  flow ended without its final line. The field is now null there, and words
  that are no address stand in `documents`, so the page is `ssrf_denied`:
  nobody can check where its tab was sent.
- **A page can no longer hold its persona by sending the tab to names that
  never resolve (F53).** Under `security.resolve_on_host` the names of a
  browser's page are looked up again once it is there; each took up to five
  seconds, one after another, and the same one again for each address. Each
  is now looked up once, eight at a time, and all the names of one page, or
  of all the pages of one flow, within ten seconds. A page refused
  because that time ran out is logged as such.
- **A flow's `wait_for` an address compares it with the pattern in one
  pass.** What a pattern matches is as before, but for an address longer
  than a `goto` may name: it matches no pattern (spec §10.5).
- **Firefox's kept head of a page is brought up to date in one pass, and
  has a largest size.** The head of a page the browser revalidated is as
  before. A head that is, or becomes, larger than the bound is not kept: a
  `304` of that page is reported as it came (spec §16.5).

## [2.1.0] - 2026-12-21

2.1.0 has the fixes of QA rounds two to four (rounds E to G) since 2.0.4.
The store gains migrations 0020 to 0022. What a caller or an operator can
newly set or meet is under Changed and Added: among them
`sessions.max_open_per_key` and the code `sessions_limited`.

### Fixed

- **A PDF on Firefox is never another request's print (F262).** Every
  print of a Firefox browser ends in one file, a page's own
  `window.print()` too, and the first file that stopped growing was
  taken for the one asked for: a print of the page before, of another
  request or another API key's, of a frame or of a tab the page opened
  could be handed over as the page's PDF. A print is now told by the
  temporary file Firefox makes as it begins and by what every document
  says of its prints, and it is refused where that is not certain (no
  PDF, and another browser for the next operation). A request that asks
  for a PDF gets a fresh tab, and loads its page only once every other tab
  of the browser is closed, one whose site has not answered yet too, and no
  process is left that held another request's page: such a process ends
  with its tab, and one that does not within 1 s (a page held up in its
  print or stuck in a script, a service worker) is ended. That takes
  some 0.2 s, 1.2 s after a page with a service worker, and requests
  without a PDF are as before. What Firefox prints is in a temporary
  directory of the browser's own under `/tmp` instead of the persona's
  profile, and goes with the browser; after more than 256 MB of it the
  browser is replaced. Within one crawl or flow a PDF may still be
  another print in the cases `docs/01-spec.md` §10.5 names, all of them
  pages built for it: such as one that keeps the keys from the browser
  and prints itself just after.
- **A tab whose site has not answered ends with its request in Firefox
  too, and a flow goes back from it (F280).** Firefox kept such a tab until
  its site answered or a request asked for a PDF, and a flow's clicks and
  typed text went into it. Every request now closes it as it ends, and a
  flow's persona looks at it for 0.7 to 2 s and goes back to its page, as
  in Chrome. A browser where such a tab does not close prints no PDF any
  more and is replaced. That also keeps a crawl's PDF where the click that
  led to a page opened such a tab beside it (review of #121): the next
  page's PDF was refused and the browser replaced. A window a page opens
  at a size of its own still keeps the typed text in Firefox (F281).
- **A crawl's result says nothing of the page its tab was on before
  (follow-up of #106's reviews).** An address typed into a tab that is
  used again (a crawl's) and that brought no page left the page before in
  the tab, and the result carried it. A file the browser saved came with
  that page's address as its `final_url`, its title, its screenshot and
  its challenge signals, so a crawl took the file for landed there. On
  Camoufox a redirect whose target did not answer in time came with the
  page's document, address and title, and so did a page that was answered
  and whose document never came to the tab, its load broken off or out of
  time: with the new page's status, and the old one's links, screenshot
  and PDF too. An answer with no content, a `304`
  Chrome kept no page for and an address that did not answer in time came
  with its XHRs, log lines or challenge signals. None of it is reported
  now; a file's `final_url` is the address that answered with it.
- **The content of a flow's capture is its own page's (follow-up of #106's
  reviews).** The `console` of a capture held every line since the flow's
  start, whatever page logged it; it now holds those of the page it
  names, and so does the result of a navigation that came by a link of
  another page. Data a page asked for and got after the tab had gone on
  counted as the next page's. The capture of a `goto` the site answered
  with no page is that answer also where a navigation of the page before
  was answered as the capture began: it had that one's status at the page
  before's address.
- **A page on which a download begins is still that page (review of
  #119).** A "your download starts now" page lost everything when a file
  began to save before its `load`: a frame's, or one the page sent the tab
  to. The load, or the click on a link to it, ended as a download and
  nothing of the page was reported. Only a file at the address asked for or
  clicked, or one a click brings with no page asked for, ends it now. Sent on to a file
  after its `load`, the page came with the file's status and headers, on
  Camoufox with the file's bytes as its `raw_body`, and nothing named the
  file. The result is now the page's own, and the sidecar's
  `unanswered_url` names the file's address, as it does in a flow, unless
  the visit or a step failed: a timeout of the page was booked to the site
  of a file it had sent the tab to. A flow whose page is answered with a
  file at its own address (a form that exports) stays on that page too.
- **A page the browser brings back has its first data and log lines
  (review of #119).** What a page asked for and logged as Chrome brought it
  back out of its back/forward cache (a flow's `back`, or a script's) was
  counted as the page's that was left. A flow's capture also looks again at
  which page the tab shows after it waited for the bodies of what the page
  fetched: a navigation answered meanwhile mixed two pages.
- **Three smaller mixes of a reused tab's pages (review of #119).** A typed
  address answered with no content is that answer also where the page before
  goes on elsewhere at that moment; the `timing` of a page no longer takes
  the late `load` of the one before it; and a tab kept for long no longer
  keeps the data of the pages it left in memory.
- **`kage fetch --json` says nothing of a page the SSRF guard refused.**
  Its `challenge` named the hosts of that page's scripts and frames and
  the vendor it saw; the page's links were kept on the result inside Kage
  too, where nothing read them.
- **A tab a page opened ends with its request in Chrome, answered or not
  (F280).** The driver reports a tab only once its site answered. Before,
  one that was held back was not closed: it went on loading, and a later
  request, perhaps another API key's, could name its address in a flow's
  `opened_tabs`.
- **A flow goes back to its page from a tab whose site has not answered
  (F280).** Such a tab stayed in front of the flow's page, and what
  the flow clicked and typed went into it while its steps said `ok`. The
  persona now looks at the empty tab for 0.7 to 2 s and goes back; a step
  that acts waits for that, and fails where the page does not come back.
- **A page that failed or never came is not asked for again once the
  attempt is over (F261).** Chrome's own error page loads its address
  again about 1, 6, 36 and 96 s after a load failed, and on from there,
  for as long as its tab is open; and a page that did not answer in time
  was still waited for, by both browsers, and asked for again whenever
  the site closed the connection.
  A persona's tab stays open after an attempt, so such a site was asked
  again and again with no attempt behind it: past its pacing and its
  pauses, and for a job that was cancelled (part of what QA round four's
  lock-05 saw of Chromium). The engines now stop such a load as the
  browser's Stop button does, once everything of the result was read:
  with the navigation, flow or self-test where the load failed, where the
  request's own load ran out of its time, where 10 s have passed since it
  was asked for, and where a flow's caller went away. That holds for one
  that was answered but not shown too (Camoufox). Anything younger,
  such as a form a flow's last step submitted, is let arrive with its
  cookies, and is stopped if it has not come 10 s after it was asked for,
  or as it fails. Results are what they were, no request waits for such a load,
  and a page that came is left alone. A request also no longer waits for
  ever for Chrome to close a tab whose load fails at that moment.
- **A crawl's retry that waits by itself keeps only who tried it
  (review of #109, F240).** It kept who it might not have when it began
  to wait, the crawl's scouts and other places' visitors with those that
  tried it; once a place changed visitor, that stale list kept it from
  being asked again when it should. It now keeps the personas that tried
  it; the rest is worked out again each time it is sent.
- **A page asks a retry that waits by itself again only for what it did
  since it was sent (review of #117, F240).** A page's report carries
  its request's earlier attempts: a block of the retry's visitor long
  before, or the reader of an earlier send when this one made no
  attempt, asked the retry again while its visitor's visit went on, and
  it was parked in the scheduler and told to wait once more. Only the
  attempts of the page's last send count now, and only a persona whose
  attempt read the page counts as its reader: one whose attempt failed
  without a block says nothing of the visit.
- **The tests of a key's daily page budget hold over midnight UTC.**
  They wait out the last two minutes of a UTC day before their job
  starts: one failed on a gate run at 23:59:57 UTC.
- **One key's sessions no longer close a site for every key (F264).** A
  session opened with a `domain` keeps its persona from asking for the
  site's `robots.txt`, so a key with a session on every ready persona left
  a site whose policy says `robots: enforce` with nobody to ask, and every
  key's fetches of it were refused `robots_no_scout` until the sessions
  ended. Such a site is now given its scout before a session for it takes
  a persona, and the sessions share the others. Where only personas in
  sessions are left to ask, because the scout was retired or the sessions
  were opened for a host of the site that ignores the file, one of them
  asks, and its session meets the `409 session_persona_conflict`
  (`robots.scout`) there is. The same holds under any `robots` policy
  for level 0 where it leaves by the scout's proxy (a pool without plain
  exits of its own; it was refused `plain_exit_unavailable`), and for
  `POST /v1/admin/sites/{site}/scout` when the site's scout is not ready.
  The persona is one the fewest keys hold, the key with the most sessions
  for the site not counted: that key gives one it has to itself, and where
  it puts its sessions does not move the draw. Other keys can still raise
  the odds against one persona by opening sessions on all the others; the
  harm is one `409` for that persona's session, which then opens another.
  Levels 1 to 3 under `ignore` and `report` need no scout and take nobody.
  A site that every persona has read within `robots.scout_quarantine` (30
  days) still has nobody to ask, with sessions or without.
- **A persona that becomes a site's scout while its fetch waits reads
  nothing of the site (F264).** A fetch that waited for its turn was not
  yet known as a reader, so its persona could be chosen as the scout, ask
  for `robots.txt` and read the page too. The scout is looked at again when
  the turn comes: a session's fetch is `409 session_persona_conflict`
  (`robots.scout`), a job's item ends with that error, and any other fetch
  goes to another persona with no attempt spent. A session's request whose
  persona is found to be the scout only once it runs now ends with the
  reason `session_persona_conflict`, not `no_persona`.
- **A session's persona never becomes the scout of the site it was opened
  for (QA round four, F248).** A session opened with a `domain` before
  the site had a `robots.txt` scout could have its persona chosen as the
  scout later, by a fetch or by `POST /v1/admin/sites/{site}/scout`, and
  then read nothing more of the site (`409 session_persona_conflict`,
  `robots.scout`). A new session now records its host (migration
  `0022_sessions_domain`, `sessions.domain`), and the scout of a site is
  chosen among the personas that hold no open session for it (unless the
  site needs a scout and nobody else is left, F264); a session
  is opened for a host with no scout chosen meanwhile. The `409` stays for
  sessions opened for no host. The choice of a scout is held per site, and
  a session holds its site's only while it re-reads the scout and stores
  the session, so a session for one site never holds up another site's
  `robots.txt`; a session for an IPv6 address counts for its site
  (review of #113). Whether a persona is the site's scout, and whether it
  is still ready, is decided under that lock alone, so a scout replaced
  meanwhile is no reason to refuse the session.
- **The stop for the lock keeps its bound, and the API says `503` for
  every lookup before a site is asked (QA round four, F258).** The 20 s
  within which a server that stopped for its database's lock exits had no
  margin (10 + 5 + 3 + 2 s), and a server that found its lock taken
  waited for its runtime's blocking threads with no bound on its way out.
  The parts are now 8 s for what runs, 4 s for the browsers, 3 s for its
  sessions, 2 s for its traces and 1 s for the runtime, which no longer
  waits for its blocking threads past it, with 2 s to spare. A session, the
  key's carried fetches, the pages it spent today, a job's
  `Idempotency-Key` and the key's open jobs that cannot be looked up
  because the database cannot be reached answer `503 unavailable`, as a
  site's scout or cached result does, where they answered `500 internal`;
  nothing was asked of the site, and no job and no result was stored. A
  server that stopped for its lock also exits from a watchdog thread once
  the 20 s are over, whatever still runs, its last log line included. The lock's
  connection is opened with the store's own options, never the pool's
  that a fence points elsewhere, and a fenced store takes no lock.
- **A worker whose lease was taken over writes nothing of the job (QA
  round four, F249).** The stop for the database's lock fenced the
  statements a server sent after its decision, not those already under
  way, and a runner whose lease had run out learnt it only at its next
  renewal: until then it could end items, end the job or write a crawl's
  frontier that another worker held. The lease is now a fencing token:
  every claim writes a token of its own into the job (`jobs.worker`, new
  for every claim), and every write of the job under the lease names it in
  the statement, against the job's row locked for it, so that a write
  whose lease changed hands, under way or not, changes nothing. Its runner
  stops working the job quietly (no pause for `error`, no retry) and the
  one that holds the lease takes it up as it stands. The result that ends
  a request the site never answered is written under the lease too, an
  item whose request the other runner wrote meanwhile ends from that
  record (or waits, `request_under_way`, while it has no result) instead
  of failing `internal`, a runner that stops leaves the holder's cancel
  nudge in place, and an item is counted in `kage_job_items_total` once
  its end is written (review of #113). Only an item whose request was
  stored before its run waits so, by itself (its site's other pages go
  on, and none of them ends the wait early), and at most ten times under
  one claim, a safety net; the attempt whose number the other runner wrote
  first is logged, not stored; a runner that lost the job stops at the
  first request it would have ended, and a request a carried fetch wrote
  after its job is made the job's (only a request of the job's key)
  instead of being taken for a lease lost, and `GET /v1/results` finds
  its item while it is no job's yet, where it answered after a while
  that the server stopped. A request taken up again whose last attempt read the page but
  whose result was never written, with no attempt left, ends
  `provider_error`, `interrupted`, where it ended `ok` with no page
  (review of #113's second and third rounds).
- **A retry that waits for a visit to end holds no other page (QA round
  four, sched-03, F240).** Under `domain_concurrency: 1` a job's page
  whose first attempt failed may not have the persona that tried it, which
  is the site's one visitor, and waits for that visit to end
  (`scheduler.visit_idle` after its last page). The job worker held the
  whole site for it: the batch, or the crawl, was `paused` `no_persona` for
  ten minutes and more while the visitor was free. The retry now waits by
  itself at its place in the job's order; the site's other pages go on to
  the visitor, and the job is `paused` only when nothing else is left.
  Those pages make the visit longer, so under one seat (and a
  `visit_idle` past a job's five minutes of patience) the retry is
  served after the site's last page of the job and `visit_idle`, or
  fails `expired: …` at the job's deadline. It is asked again early when
  a page of the site (in a crawl, of the retry's own place) says the
  visit may be over (a persona that did not try the retry read it, or
  one that tried it was blocked on it); a crawl's other places go on
  while a page waits for its own. A session's retry excludes
  nobody and still waits with its site. A worker that takes the job up
  again (a restart, a visitor's break) lets a retry a persona tried
  before wait by itself too. A job given back says the reason of the wait
  whose time it gives (it gave a retry's `no_persona` with a held site's
  time), and a batch with items to start is not given back while every
  place in flight is taken.
- **The test of the cap on a key's carried fetches waits for its cache
  (F259).** It filled the response cache with a fetch under a 300 ms wall
  time, and a loaded runner carried that fetch on (`202`, seen once in
  #98's CI). A carried fill is now waited for until its job ends, and the
  wall time is 2 s, long enough for the page the cache serves.
- **A read while the tab waits for the next page is no stuck renderer (QA
  round four, flow-01, F238).** On Chromium a flow whose click sent the tab
  to a page that answered late or never marked the page as one whose
  renderer is stuck as soon as a read waited 10 s for that page (Chrome
  answers no read of a tab between two documents): the look at the focus
  after the click took 12 s, every later read failed, and a step after the
  click that read the page failed `flow_step_failed`, so the dead site was
  booked nothing. On Chrome a read while a navigation of the tab is under
  way now waits until the read limit counted from when the navigation was
  asked (its redirect hops are one wait, though the driver reports each
  hop finished) and never past the flow's end; then every read fails at
  once, without asking the browser anything, as a `timeout` of the
  address the tab was sent to, until that navigation ends, and the next
  request takes a fresh tab (as it does whenever a navigation is under
  way). A step that read then fails `timeout`; a step that failed
  otherwise while that navigation, under way when it began, was out of
  time by the read limit (a wait for an address or an element that never
  came) fails `timeout` with its own words after it, decided without
  asking the page. The result names the address (`unanswered_url`) either
  way, even if its request failed after the step or the page sent the tab
  elsewhere since, and Kage books the timeout there; an address the SSRF
  guard refuses (under `security.resolve_on_host` also by the addresses
  of its name) makes the attempt `ssrf_denied` and is booked nothing. A
  `300` or `305` with a `Location`, which no browser follows, no longer
  makes the result name the address it points to as one that never
  answered. A step that failed sooner keeps its own words. The look at
  the focus does not ask such a tab, nor does the way back's first look;
  Firefox, whose reads the page before answers, is as it was (F235); a
  page whose reads go unanswered while no navigation is under way is
  still a stuck renderer (F103).
- **Chrome's way back from a redirect still under way (F253).** A `back`
  right after a click whose redirect had not arrived failed on Chromium
  ("the page before did not finish loading") because the steps before it
  had taken the page for a stuck one (flow-01). It now goes back as on
  Firefox; #101's parity case asserts it.
- **A driver step that runs out of its time names its own budget (F255).**
  A step with `human: false` is given what is left of its time after the
  wait for its element; when the driver ran out of it the step failed in
  the driver's words, which named that left-over time (`Timeout 37ms
  exceeded`). It now fails as its budget does: `click did not finish
  within 1000 ms`.
- **Work of a request that is over keeps to its own tab (F252).** A step a
  flow gave up on, still running after the flow returned, read the next
  request's tab and noted what it saw in that request's state (F96's
  class). Such work, and a step whose time ran out while its flow's final
  page is captured, now keeps the tab and the document of its own
  request: it asks the page nothing (its reads fail at once), asks the
  driver for no click, picture, print or kept body of the tab, notes
  nothing in the next request's state, and puts no new document state in place of
  its own request's; nor does the tab a request leaves put anything in
  the next request's while the fresh tab opens. On Firefox, which prints
  every PDF of a context into one file, a given-up print's polling went on
  beside the next print and could hand it the earlier page or remove its
  file. One page is printed at a time now, within the print's own time; a
  print that ended without its file holds the file until Firefox wrote it
  and it was removed, and one asked for meanwhile waits within its own
  time. A file that has not come after 120 s is never waited for again.
  While a print's file has not come the browser is replaced before its
  next operation, so that a page that keeps `Ctrl+P` from the browser
  costs no later flow of the persona its PDF. A PDF that could not be
  printed no longer takes the rest of a flow's final page with it: the
  result has no `pdf` then, and the sidecar's log says why.
- **No second browser on a profile whose first has not ended.** A
  persona's context that was opened again while its browser still closed
  (after a failed or idle close, or as it was recycled) got a second
  browser on the same profile. The open now waits for the close, 15 s at
  most, and fails `internal` until that browser ended; a close that never
  ends makes the sidecar unhealthy, as an operation that does.
- **A crawl's link answered with no content (QA round three, crawl-02).**
  At level 2 a clicked link the site answered `204` or `205` came back
  `ok`, reason `download`, with no status, in Chromium and Camoufox, or,
  in Chromium after going back to the page, waited for a load until the
  request's budget and failed `timeout`, and the reader's tab was dropped.
  The sidecar ends a click's wait at once on such an answer and reports
  its status, the click arrived, a redirect before it included; the result
  is `ok` with its status and the answer's address as `final_url`, no
  title or artifact of the page the tab still shows (typed or clicked), and
  the reader's tab stays on the page the link stands on. A crawl took that
  page's address for the one it landed on and counted a duplicate.
- **A blank page that names a frame (QA round three, class-01).** The
  `soft-blank-page` rule's exception for a page whose content is in frames
  was a pattern on the markup, so a page that renders no text and names
  an `<iframe>` in a comment, in a tag manager's `<noscript>` snippet or
  as a hidden pixel was `ok`. It now counts the frames a reader is shown
  (`shown_frames`, a new condition of the signature file): not one in a
  comment, in `<noscript>`, hidden, or of a width and a height of 0 or 1
  (a frame a script sizes, small on one side only, counts).
- **A sitemap on another host of the site under `enforce` (QA round
  three, crawl-03).** A sitemap a `Sitemap:` line or an index named on
  another host of the crawl's site was asked for before that host's
  `robots.txt` was read, and although the file disallowed it. That host's
  file is now read first, by the site's scout, and a sitemap it disallows
  is listed `robots_denied` and not asked for; one that cannot be had holds
  the site, as the seed's does.
- **Links of an untyped JSON body (QA round three, crawl-01).** At level 0
  a body of no `Content-Type` was read for links when it was text, so the
  escaped quotes of a JSON body made an address the crawl asked for. A
  body of no type is HTML only when it begins as HTML does, as a
  browser's MIME sniffing takes it; a JSON, XML or plain-text body gives no
  links, typed or not.
- **A site's empty `4xx` over `https` in a browser (QA round three,
  browser-02).** An empty `404`, `451` or other `4xx` (not `403`, `429`)
  that a browser replaced with its own page inside a tunnel is the site's
  `ok` with its status, as at level 0 and with a body: not retried on
  another persona, nothing booked, no count toward the server-error pause;
  a flow's `goto` that stopped there fails its step `flow_step_failed`, not
  retried. It was `provider_error` `navigation_failed` (`connection_failed`
  in a flow), retried, in both engines. Over plain `http` it stays a failed
  navigation (F189).
- **Firefox's head of a page (QA round three, browser-01, browser-03).**
  Lines Firefox joins with a line feed (two `WWW-Authenticate` challenges,
  as an IIS site sends `Negotiate` and `NTLM`; `Proxy-Authenticate`) come
  back one line each, as in Chrome and at level 0; the value held a raw
  line feed, in the result and in the persona's `kept-heads.json`, which is
  read as the lines from now on. A revalidated page keeps its own
  `Content-Type`, `Content-Encoding`, `Content-Length`, `Content-Range`,
  `Content-Location`, `Content-MD5` and `ETag` where the site's `304` names
  others, as both browsers do: a `304` that named `text/plain` made the
  result of an HTML page `text/plain` (and its `extract` null) on Firefox
  from then on.
- **The body of a page Firefox revalidated (QA round three, browser-05).**
  `include: ["raw"]` gives the kept page's body, and keeps its artifact,
  on Firefox as on Chrome: Firefox's driver refuses a body for the wire's
  `304`, so the engine reads the page's entry of the browser's own cache
  in the persona's profile (read only, never through the page), its
  content coding undone. Since 2.0.4 such a result said `200` with
  `raw_body` null.
- **Chrome's header order (QA round three, browser-04).** A Chrome page's
  `headers` are in the order the site sent them, read from the head as
  Chrome's debugger quotes it from the wire; they came sorted by name.
  Over HTTP/2 and HTTP/3, where the debugger has no such text, they stay
  sorted.
- **A `304` the browser kept no page for (QA round three, class-02).** A
  site's `304` to a typed address the persona's browser has no page of is
  `ok` with its `304` in both engines, as at level 0: Chrome's engine
  reports the wire's `304` and its fields, which Chrome's debugger heard,
  where Chrome broke the load off. It was `provider_error`, `aborted`,
  with no status, on Chrome.
- **A `304` the browser kept no page for, behind a redirect and from a
  flow (QA round four, b85-01).** The same `304` reached through a
  redirect is `ok` with its `304`, its fields and its own address on
  Chrome too, the redirect among the hops (it was `provider_error`,
  `aborted`, status `302`, `final_url` `about:blank`). A flow's `goto`
  the site answers with no page (that `304`, a `204` or a `205`, a
  redirect before it included) is a step that went where it was sent, and
  the flow goes on, its page that answer, as a typed address's is, until
  the tab shows another page. Before, the step failed `aborted`
  (`flow_step_failed`, the job `failed`), on Chrome for the `304` and in
  both engines for a `204` or `205`. Such a capture's `url` is now the
  `goto`'s address without its fragment (it was the address the tab
  showed), its `final_url` the address that answered, and it carries
  nothing of the page the tab still shows: no XHR, console line or
  challenge signal.
- **What the page before fetched while a navigation waited for its answer
  (review of #106).** The XHR and fetch answers, and the scripts, that
  came to the page a tab showed between the start of a navigation (a
  flow's `goto`, a typed address in a reused tab, a redirect's hops) and
  the answer to it were reported in the next page's capture, which named
  only the next page's address. They are dropped when an answer that
  brings a page comes. Still open: what arrives between that answer and
  the browser's commit of the new document is counted as the new page's.
  That window is Camoufox's, whose driver names an answer before its
  document is shown; Chrome's names none before enough of it came.
- **A revalidated page's header order on Chrome, documented (QA round
  four, b85-02).** A page Chrome revalidated (answered `304`) has its
  lines in the order Chrome's debugger announces them, not the site's:
  the debugger quotes only the 304's own lines from the wire. The spec and
  the Chromium runbook now say so; Firefox keeps the order it kept the
  page's head in.
- **A file the browser saved carries no body (QA round three,
  crawl-04).** A typed address answered with a file (`ok`, reason
  `download`) has no `raw_body` and keeps no `raw_body` artifact in either
  engine, whatever `include` asks: Camoufox's result carried the file's
  bytes, Chrome's nothing. A scout still reads a gzipped sitemap from what
  Camoufox hands over.
- **A hidden link with `^` or `|` in its address (QA round three,
  extract-06).** At levels 2 and 3 a link a style sheet hides is left out
  of `extract.links` however the browser spells its address: Firefox and
  Chrome percent-encode `^` in a path, Chrome `|`, and such a link was
  kept.
- **The guard's edges (F181).** Under `egress.mode: direct` with
  `security.resolve_on_host`, a name of `egress.direct.private_names` is
  fetched: the guard's host lookup lets it resolve to a private, loopback,
  CGNAT or unique-local address as the forwarder does (never link-local,
  metadata or multicast); every such name was `422 ssrf_denied` at
  acceptance while `kage config check` said it may resolve privately (QA
  round two, ssrf-03). A redirect hop's one trailing dot is the name's
  own, as a target's is: the hop is asked for, judged and matched without
  it, so a hop to a listed name spelled `name.` is that name and no longer
  `ssrf_denied` at every level, and under the pool the proxy is no longer
  asked for `name.:port` (ssrf-05). One redirect more than
  `http.max_redirects` ends `provider_error`, `too_many_redirects`, not
  retried, at every level; a browser's chain was `ssrf_denied` (ssrf-07).
- **A level 0 hop the proxy refused (QA round three, level0-01).** A
  redirect hop of the http path whose tunnel the proxy refused (a `403` to
  its `CONNECT`) ends `provider_error`, `proxy_refused`, not retried and
  nothing against the site, as the same target asked for directly and a
  browser's hop do (F189): the hop the client failed on counts among the
  attempt's own targets, and a hop to another site under the exit it left
  by. It was `connection_failed`, asked three times, and booked as the
  site's server error, so the site's next page waited 30 s, then 60 s.
- **A proxy that drops the SYN (F197).** The forwarder's connection to a
  proxy takes at most 5 s (`PROXY_CONNECT_TIMEOUT`, within
  `forwarder.connect_timeout`, which still bounds the proxy's answer to a
  tunnel): such a proxy cost the whole connect timeout (20 s) before
  F159's immediate refusals began.
- **A credential Kage's own forwarder refused (F211).** A `407` of the
  forwarder for a credential that names a persona but is not its own is
  noted by that persona and the target, and logged at `info` with the
  persona; a page of it that failed meanwhile ends `provider_error` with
  the new reason `forwarder_refused`, retried, nothing against the site or
  the proxy. With a tunnel of the persona to the target still open, it
  counted as the site's failure.
- **One server per database (F174).** Kage is single-instance (ADR 0005):
  a server holds a Postgres advisory lock on its database for its life, on
  a connection of its own, and a second `kage serve` on the same database
  exits at once with "another kage server is running on this database".
  A server killed and started again starts at once (Postgres lets the lock
  go with the session); one that lost its connection takes the lock again,
  or stops when another took it meanwhile. Spec §16.6 no longer promises a
  take-over by another server: a job's lease moves to the server started
  after the one that stopped (QA round two, pool-03: a job taken over by a
  second server hung `running` for good).
- **A client that hangs up leaves the queue (F128).** A synchronous fetch
  whose caller goes away within the wall time is taken out of the
  scheduler's queue: nothing is asked of the site for it, and its request
  ends `provider_error` with the reason `cancelled`; a page that was being
  fetched is finished. `kage_api_requests_in_flight` comes down for such a
  request; it only ever rose (QA round one, sched-02, sched-03).
- **A page that waits for a persona says so (F130).** A fetch carried on
  as a job waits in the scheduler as a job's page (its priority, five
  minutes for its persona) and is then told when to come back, so its job
  is `paused` with the reason and the moment instead of `running`,
  `paused: null`. A job nobody may serve within its patience (the daily
  cap, a cooling, the night) is told when even while the site has no room
  for another visit; it waited in the queue for the visits to end (QA
  round one, sched-08).
- **Crawl counters (F139).** A link no request can be made for (longer than
  8192 bytes) is `skipped.invalid_url`: no item, no page of `max_pages`;
  it failed `invalid_url` and took a page without a request, and the page
  after it was never read. A page that waits for its site or its visitor is
  `waiting`, not `fetching`, and is not in `pages` until it is asked for
  again (QA round one, crawl-07, crawl-08).
- **Flow and webhook words (F140).** A `wait_for` of `ms` longer than what
  its step may take fails the step instead of succeeding after the
  shorter time (jobs-11). The spec says which actions take `human` (the
  seven a person does with the mouse and keys; jobs-09), and that
  `webhook.deliveries` has one row per event with its last attempt, every
  attempt being kept in the store (jobs-10).
- **A job paused for the pool's return looks again when a backoff ends
  (F156).** Work nobody is ready for is told to come back when the first
  backoff of a proxy that keeps a persona that could serve it ends, not
  every minute of a backoff that can last an hour.
- **A crawl's page a dead worker left running ends with a cancel (F157).**
  Pinned by a regression test: the resume path ends such a page and its
  request `cancelled`, as for a batch and a flow since F109.
- **A flow's later site is booked its own server errors (F162).** What a
  flow's end says of a site's health (a timeout, a server error) is booked
  to the later site that showed it, whose own pause then holds the next
  flow that goes there; the first site is not paused for it.
- **Three nits of F101 and F102 (F163).** `verdicts::saved_not_shown`,
  which only tests used, is gone; `forwarder::Denials` forgets a caller
  refused nothing for 15 minutes; a later `goto`'s robots check reads the
  policy the request holds since it began.
- **A flow's cancel stops it at the step under way (F175).** Kage hangs up
  on the sidecar, which finishes the step and begins no other; the flow's
  items are `cancelled` and the job `cancelled`. A flow used to run to its
  last step after a cancel and end `succeeded` (QA round two, pool-04). A
  server that stops still waits for a flow under way.
- **A flow's result carries the robots verdict of where it ended (F186).**
  Not its first site's: a page on a later site reports that site's file,
  with its `Crawl-delay`, and a click to an address the file disallows
  never says `allowed: true` (QA round two, flows-01).
- **A fetch redirected to another site's wall books the block to that
  site (F187),** as a flow does since F101: the persona cools there and
  that site's breaker counts it; the site that only redirected is left as
  it was (QA round two, flows-03).
- **A body cut at `max_body_bytes` says so, and half a page is not kept
  (F122).** The result and its attempt carry `truncated` at every level
  (a browser's document cut at the limit counts), the extraction says
  `truncated: "max_body_bytes"`, and such a result is not put into the
  response cache. Before, the cut page was `outcome: ok` with nothing that
  said so, extracted as if whole, called not thin and cached (QA round
  one, extract-04). Migration 0020 keeps the flag with attempts and
  results.
- **The parse of a page is bounded in time (F147).** html5ever's parse
  grows with the square of the nesting; the page is now fed in slices and
  a parse that has taken ten seconds stops there, with
  `extract.truncated: "parse_time"`. Before, a page of a few hundred
  kilobytes nested two hundred thousand deep held a thread for minutes.
- **The markdown of nested quotes and lists grows with the page (F173).**
  Quotes and lists nested past sixteen are written as the blocks they
  hold, and no block is copied once per level of nesting. Before, 4000
  nested blockquotes made 32 M characters in 22 s (QA round two,
  http-07).
- **Markdown says what the page says (F142).** `~` and an `&` that would
  read as an entity are escaped, a parenthesis in a link's address is
  escaped, and a `|` in code in a table's cell is escaped; before, a
  paragraph of `~~~` opened a fence that ran to the end, `)` ended a link
  early and `&amp;amp;` read as `&` (extract-10).
- **Artifacts honour a client's refusal of gzip (F142).** `GET
  /v1/artifacts/{id}` reads `Accept-Encoding` by RFC 9110: a weight of 0 in
  any spelling refuses, and `gzip` named wins over `*`; before,
  `gzip;q=0.000` and `gzip;q=0, *` got gzip (extract-09).
- **A `<main>` is the content of its page whatever it holds (F141, the
  owner's decision of 2026-11-05).** Where the rules find less than a few
  sentences, the page's `<main>` is its content: a table of prices, a
  list, a poem. Before, such a page had `word_count: 0` and
  `thin_content: true` (extract-05).
- **`extract.links` at levels 2 and 3 leaves out what the browser shows
  nobody (F123).** The browser is asked for its links with whether each is
  shown, and a link a style sheet hides is left out, as the crawl leaves it
  out (extract-06).
- **A cache hit whose body is gone is a miss (F124).** An entry whose
  stored body is gone from the artifacts volume is a visit that fills the
  entry again; before, it answered `cached: true` with `raw_body: null`
  for as long as the entry lived (extract-08). A cached level 0 hit asked
  only for `dom` now carries its `raw_body`, as the fresh answer does.
- **Bytes of no type that are no text get no `extract` (F180).** The
  sniffing that keeps `raw_body` null decides; before, such a body had an
  empty extraction with `thin_content: true` (QA round two, http-08).
- **A release image moves no tag until it passed every check.**
  `release.yaml` pushed each image with its tags (`X.Y.Z`, `X.Y`,
  `latest`) before Trivy scanned it, so the `kage` image of v2.0.3, which
  the scan refused, carried `2.0.3`, `2.0` and `latest` unsigned and
  unattested. Each image is now pushed by digest only, and a `tags` job
  tags both once both were scanned, signed and attested, and checks that
  every tag names the signed digest.
- **A doubled letter is typed as two presses (F202).** The behaviour
  engine held a key 35 to 160 ms while the next press could come 60 ms
  later, so the second press of a doubled letter came while the key was
  still down, and the X display dropped it: `hello` arrived as `helo`
  (about one same-key repeat in fourteen). A key is now up before it goes
  down again: such a press waits until 15 to 45 ms after the release.
  Holds are drawn as before and every other interval too; over 3000 plans
  the mean interval moved from 147.2 to 147.7 ms (spec §10.4).
- **A verdict needs a document to judge (F116, F86).** A successful
  `HEAD`, a `204` or `205` (which a browser breaks off as `aborted`), a
  flow's screenshot or PDF captured without the document, a page whose
  content is in frames and an empty 200 of no type are answers at every
  level, never a block: the classifier's body rules judge nothing where
  there is no document, `soft-blank-page` leaves a page of frames alone and
  `soft-empty-body` asks for HTML. Before, a HEAD was `soft_block`, a flow's
  screenshot of a good page `soft_block`, a 204 at level 2 `provider_error`
  and a page of frames cooled its persona for hours (api-08, jobs-02,
  policy-08, policy-09, extract-07).
- **A crawl takes links from HTML only (F118).** A JSON, XML or plain-text
  answer gives no links: before, level 0 read the escaped quotes of a JSON
  body as an attribute's and asked the site for an address no page named
  (crawl-01).
- **`enforce` covers the sitemaps a crawl would ask for (F119).** A sitemap
  the site's `robots.txt` disallows, the guess `/sitemap.xml` or a file a
  `Sitemap:` line names, is not asked for and is listed `robots_denied`
  (crawl-05).
- **A link answered with a file is one request (F120).** The site's
  answer, `ok` with the reason `download`: no other persona types it, the
  reader stays, and the next page is clicked from the tab, which still
  shows the page the link stands on. A typed address answered with a file
  is the same. Before, every persona of the site asked for the file in turn
  and the item failed (crawl-06).
- **A click on a file ends at once in Chromium (F120).** The sidecar ends a
  click, or a typed load, the moment the browser begins to save a file
  (the driver's `download` event, and in Chromium the main frame's answer
  with `Content-Disposition: attachment`, since Chrome holds a plain
  `http` download for the person and its driver hears of none). Before,
  Chrome's driver reported the file's answer like a page's and the click
  waited for a `load` that never comes until the request's budget ran out,
  60 s by default, on every release since entries click (engine-chromium
  runbook).
- **Every block signature is bounded (F125).** The six rules that matched a
  marker in the body alone need a status other than 200 or next to no
  text, so a long article that quotes a vendor's block page is no block;
  a classifier test holds every shipped rule to it, with fixtures of the
  quoted pages (policy-02).
- **What a result and a label say of a block or a visit (F143).** The
  `vendor` label of `kage_requests_total` and `kage_attempts_total` is the
  result's `block.vendor` (policy-07); `referer_strategy: search_engine`,
  which no results page can serve yet, is a typed visit that says `direct`
  (policy-10); a site's own 407 over plain http (no `Proxy-Authenticate`) is
  `ok` with its status at levels 0 and 1, not `proxy_failed` (policy-11).
- **A `304` to the robots.txt scout keeps the file (F209, F90's first
  half).** A scout answered `304 Not Modified` once the kept answer ran
  out keeps what was kept (the file, or "there is none") for another
  `robots.ttl`; before, the file was dropped and the site was
  `robots_unavailable` for `robots.error_ttl` (an hour). A 304 with
  nothing kept is "unreachable" as before (QA round C's level 0 over
  `https`, tls level0.sh check 6), and its log line says
  `revalidated: false`.
- **A persona that met a wall where a fetch was redirected is held from
  the site that redirects there (F219).** The wall is booked to the site
  that showed it (F187), and for a day after a fetch of a domain last
  ended on another site, a persona that cools on that site is held from
  the domain too, until that cooldown ends and at most for that day; the
  domain's next page went to the same persona, its visitor, and into the
  same wall. The domain's robots.txt scout is not held: it reads none of
  the domain's pages, and without the file an enforcing site cannot be
  read at all.
- **`KagePoolUnavailable` counts no proxy that carries nothing (F195).**
  A proxy marked `exit_shared_with` is `degraded` but carries no persona
  and no level 0; `kage_proxy_state` counts it as `backoff` while the mark
  lasts, so a pool whose answering proxies share an exit reads as no
  usable proxy.
- **No span event carries what a log line says (F196).** The trace
  exporter strips every span event to its level, its target and where it
  was written, so no seed, path, address or token in a line leaves the
  process in a trace, whatever the line holds (spec §20); the line itself
  is in the log with the span's ids. A line's own field named `level`,
  `target` or `code.*` is dropped as well, and an error's text no longer
  reaches the span's status description (a message-less `warn!(%error)`)
  or its `exception.message` (a `&dyn Error` field).
- **A refused handshake is a webhook's `tls`, not `connect` (F208).** A
  receiver whose certificate Kage refuses, or whose TLS ends the
  handshake, shows `last_error: "tls"` in the delivery log; a connection
  that could not be made or broke off is still `connect`.
- **The health probe's `407` (F210).** A `407` read inside the tunnel of
  an `https` echo is the echo's answer (an echo that did not answer), not
  the proxy refusing its login (`proxy_auth`); the proxy's refusal of the
  tunnel still is.
- **Character references in a `<meta>` charset at level 0 (F212).**
  `content="text/html; charset=&quot;shift_jis&quot;"` and
  `charset="&#x73;hift_jis"` declare Shift_JIS, as in Chrome, whose
  tokenizer decodes them.
- **A page's text is decoded once (F213).** The subresource emulation, the
  classifier and the reader of a level 0 or level 1 page each decoded its
  body again; the text is decoded at its first use and shared.
- **No panic on a span past the last date in the health checker (F194).**
  Every date the checker adds a span to is held at the last date there is
  instead of overflowing; unreachable since the interval is bounded to a
  day (#58), but the checker is a library.
- **The persona manager's test waits for the directory (F206).** The test
  read the directory right after the store's row; only the health probes
  read the directory, and a probe in that instant presents as one an
  instant before the persona existed, so production shows no gap.
- **CI's `setup-rust` cannot take the job's whole time (F207).** Each
  `apt-get` call is bounded and tried three times, a stalled cache
  download is given up after five minutes per segment, and every step
  that uses the action is bounded to 15 minutes; `apt-get update` once
  stalled the `rust` job for 45 minutes on a mirror (run 42081090157).
- **The QA harness runs from a copy without the executable bit (F198).**
  `tests/qa/*.sh` are executable in git, `stack.sh fast` runs itself
  through `bash`, and `just lint-scripts` (in `just lint` and CI's `node`
  job) refuses a shell script that is not executable in git.
- **A cancelled flow's persona waits for the step under way (QA round
  three, flows-01).** A flow's cancel hangs up on the sidecar, which
  finishes the step it is at on the persona's context (F175); the
  scheduler gave the persona out at once, and every request it took
  meanwhile, another key's, a session's, a flow job's or a crawl's, was
  refused `context_busy`, booked as a failed attempt and counted as a page
  of the persona's day on the site. The job still ends at once, but the
  persona takes no other work until its context runs nothing again, at
  most for the attempt's time and 20 s counted from the cancel. An
  attempt that meets a busy context anyway (a server that was killed left
  it) waits for it and asks again; one still refused at its bound spends
  no retry, is no page of the day and gives a breaker's trial back. A
  context still busy at a request's third such attempt holds its persona
  the same way, so that the persona's next requests do not each wait it
  out.
- **The wait for a cut flow's context holds it, and the http path's
  cookies wait for a busy context (review of QA round three's flows-01).**
  While Kage waited for what a cut flow left running, the context counted
  as nobody's: another persona's open could close it for room, which the
  busy sidecar refused, and Kage forgot a context that still filled the
  sidecar, so the next open failed `context_limit`. And the cookies the
  persona's http path earned were left out of a browser whose context was
  busy, with a warning; they now wait for it as the page does.
- **A job that waits for its proxies' backoff is told when the first one
  ends (QA round three, flows-02).** F156 did not hold: a persona whose
  proxy is in backoff is stored `cooling` (`proxy_backoff`) and had no
  moment to come back, so a job was still told "a minute on" through a
  backoff that can last an hour. Such a persona now carries its proxy's
  `backoff_until`, and `paused.until` is the first one's.
- **A job's page never waits for a visit that does not end (QA round
  three, lock-01).** A job's retry leaves out the persona whose attempt
  failed; when that persona was the domain's one visitor under
  `domain_concurrency: 1`, nobody the page could have was visiting and
  there was no room for another, and nothing planned it again: after a
  kill and a restart of the server a crawl's page (sometimes a batch's)
  stayed `running` with nothing in flight until a cancel. The page now
  waits for that visit to end (`scheduler.visit_idle` after its last page
  at most) and goes on then, or is told the moment when that is past its
  patience. A context another server opened with other parameters
  (`context_conflict`) is the persona still busy, as `context_busy` is: no
  retry spent, no page of the day; since asking again is refused the same
  at once, the next attempt goes to another persona.
- **The documents say what Kage does (F145).** The block report runbook
  names `block.type` (it said `block.kind`) and no pacing "that never
  fetches"; the observability runbook names `bandwidth.monthly_cap_gb`;
  every `docker compose` command in the runbooks names its file; `repo.md`
  lists the ten coverage-gated crates and the five sidecar packages;
  `first-start.md` gives today's download and disk sizes; D2, D4, D17
  and D38 of `docs/00-decisions.md`, and ADRs 0002 and 0006, say what
  superseded them; the changelog's dates are its tags' (1.0.0, 2.0.0,
  2.0.1 and 2.0.3 were not); three runbook sentences that said "before
  2.0.3" of fixes that shipped in 2.0.4 say so (QA round one, docs-01,
  policy-05, docs-03 to docs-09).
- **The end-to-end suite in a closed world (F221).** `CONTRIBUTING.md`
  says how a gate runs it with nothing leaving the machine: which images
  to pull before the egress rule, the rule with an `NFLOG` capture (a
  nested namespace logs nothing with `LOG`), and which dropped packets to
  expect.
- **What the runbooks left out (QA round three, bgcalls-01, bgcalls-02,
  ops-01, ops-03).** The browsers' own calls: Chrome's `www.google.com` at
  every request, its query to Google's Autofill server with the signature
  of every page with a form it reads (kept, as stock Chrome does it, and
  written down as `docs/security-review.md` T9), Camoufox's media plugin
  manager asking Mozilla and Google 20 to 27 s after a browser starts, and
  under `egress.mode: direct` all of it from the host's own address. An
  override file is read only when every
  command names it beside `compose.yaml`, which the runbooks now say where
  they prescribe one. And an upgrade: back up before it, `migrate` applies
  the new schema, and the way back to the older release is that backup
  (`fetching.md`, "Upgrading Kage").
- **Two characters on one key are typed whole (QA round three,
  browser-06).** F202 let a key come up before it went down again only
  where the next character was the same letter, so two different
  characters on one key (`5` and `%`, `7` and `/`, `q` and `@` or `e` and
  `€` with AltGr on the German layout) still came while the key was down
  and the display dropped the second: `25%` arrived as `25` and `q@` as
  `q`, in both engines, while the flow's `type` step said ok. The planner
  now asks the display's keyboard which key each character is on, on any
  of its levels, and such a press waits until 15 to 45 ms after the
  release; a text with no such pair is planned exactly as before
  (spec §10.4).
- **A letter the layout lacks is typed as a hand types it (QA round
  three, browser-07).** A character the persona's layout has no key for
  (`é`, `ç`, `ñ` on the German layout) was typed on a spare key mapped at
  the press: the press waited up to 60 ms for applications to read the
  change while its release kept its planned time, so such keys were held
  0 to 29 ms and their neighbours' holds collapsed, and Chrome named the
  key `"\u0000"`. In Chrome a letter a dead key makes is now typed as a
  German typist types it, `´` then `e`; every other such character (all of
  them in Camoufox, which does not compose dead keys on the display) gets
  a spare key of its own before the text's first key, chosen among those a
  page hears with no `code`, so its press is on time and held as long as
  any other (medians of such holds went from 0.46 of the other keys' to
  1.03–1.05 in both engines). The page still sees such a key with an
  empty `code`; that tell is written down in both engines' runbooks
  (spec §10.4).
- **A body is an object (QA round three api-01).** A JSON array was read
  as the object the document names, by the order of its fields: a fetch
  made from `["https://…","GET",{},null,0]`, a session opened from
  `["id"]`, a `wait` taken from `["load",null,0]`, a flow's step from
  `["click","#next"]`, and the objects inside a step (a screenshot's or a
  PDF's `options`, an extract's `xhr` and `extract`). Each is `422
  validation_failed` now, naming the member where there is one.
- **Every status in the document (QA round three api-02, api-09).** An
  operation with a query parameter names the `422` it answers for one it
  cannot read (`GET /v1/admin/audit`, `/personas`, `/personas/{id}`,
  `/proxies`), `GET` and `DELETE /v1/sessions/{id}` name
  `422 invalid_session_id`, and the seven operations that need the proxy
  pool (`POST /v1/sessions`, a persona's retire, regenerate and self-test,
  a proxy's probe and replacement, `GET /v1/admin/pool`) name their
  `503 unavailable`.
- **A site's scout is named by a host (QA round three api-03).**
  `POST /v1/admin/sites/{site}/scout` refuses a wildcard and a label over
  63 characters as the policy preview does (F136), `422 validation_failed`
  with `field: site`; `*.x.test` gave `x.test` another scout.
- **The limiter's refusals of admin calls are on the trail (QA round three
  api-04).** An admin call refused `429` for the key's own limits (at
  `/metrics` and `/docs` too) is written to the audit trail, `denied`, with
  its status, code and `limit`.
- **`budget_exhausted` is counted (QA round three api-05).**
  `kage_api_refusals_total{code="budget_exhausted"}` counts every fetch the
  key's daily page budget refuses; it stayed at zero.
- **A fetch sent while the server stops (QA round three api-06).** It is
  `503 unavailable`, as a job is, and nothing of it is kept; it was a
  stored `200 provider_error shutting_down` that cost a page of the budget.
- **Webhook origins keep their passwords (QA round three api-07).** A
  refused entry of `webhooks.allowed_origins` or `webhooks.private_origins`
  is named by its place (`webhooks.allowed_origins[1]`), never printed.
- **Durations and days the program can count with (QA round three
  api-08).** Every duration is at most ten years (`3650d`) and
  `artifacts.retention_days`, `jobs.retention_days` and
  `personas.upgrade_backup_days` at most 3650, refused at load and by
  `kage config check`: `KAGE__ARTIFACTS__RETENTION_DAYS=4294967295` made
  every fetch panic and `KAGE__SESSIONS__MAX_LIFETIME=200000000d` every
  session, while `/readyz` said ready. A date counted from a duration stops
  at the last one a timestamp has rather than panic, and a fetch whose
  task panicked is `500 internal`, no longer "the server is stopping".
- **Nested code is one code span (QA round three, extract-01).** A code
  span holds no code span, mark or link: nested `<code>` elements and what
  is inline in them are written as one span with their text. Each level
  was a span around the inner one with a fence one backtick longer, so
  the markdown grew with the square of the depth and its time with the
  cube: 4000 levels (61 KB) took 26 s for 16 M characters, and a 300 KB
  page held a core for more than half an hour.
- **Markdown reads as text where the page had text (QA round three,
  extract-02).** The guard of F142 now covers every line a hard break
  starts (`Features:<br>- Waterproof` is no list), a mark alone (`#`,
  `-`, `+`, a line of `=`, no longer an empty heading, an empty item or a
  setext underline), a `!` right before a link (no image) and the closing
  `#`s a heading's text ends with (`## Section \#`).
- **A `<dialog>` is never content (QA round three, extract-05).** Open or
  closed, as the role `dialog` was already; a closed one is also what the
  markup hides, in a `<main>` taken whole too.
- **An artifact's two representations have two entity tags (QA round
  three, extract-03).** `GET /v1/artifacts/{id}` sent the gzip and the
  unpacked bytes with one strong `ETag`; the gzip's is now the content's
  hash with `-gzip` after it (RFC 9110 §8.8.3).
- **No cut body an older version cached is served as whole (QA round
  three, ops-02).** The response cache's key is at version 3: an entry
  that 2.0.4 or earlier kept may hold a body cut at `max_body_bytes`,
  which nothing in it marks, and after an upgrade it was served as
  `cached: true, truncated: false` until it expired. Those entries are no
  longer found and expire as before. Results stored before migration 0020
  (F122) read `truncated: false` whatever their body was: those bodies
  were not looked at.
- **`robots.matched_rule` names the pattern as the file writes it (QA
  round three, level0-03).** Since F179 it was the rule as compared, an
  escape of an unreserved character decoded and others in upper case
  (`Disallow: /a/~user` for the file's `Disallow: /a/%7euser`); its
  pattern is the file's again, and the comparison is unchanged. Its key
  is always spelt `Allow:` or `Disallow:`, whatever the file's case or
  spacing (QA round four's pool0-03: the documents said the whole line).
- **An unreachable robots.txt is never `allowed: true` (QA round three,
  level0-04).** A page refused `robots_unavailable`, and a page of a site
  that reports its file while the file is kept as unreachable, say
  `robots: { fetched: false, allowed: false }`; they said `allowed: true`
  beside the refusal.
- **A followed downgrade is recorded (QA round three, level0-05).** A
  redirect of the http path from `https` to `http` is followed, as a
  browser follows it, and kage's log now says so at `info` with the hop's
  number and both hosts; spec §9 promised the record and nothing kept it.
- **A body cut inside a character ends at the last whole one at level 0
  (QA round three, extract-08).** The http path decoded the cut bytes
  with a replacement for the broken last character, so `raw_body` and
  `extract.text` ended in U+FFFD and `raw_body` could be longer than
  `max_body_bytes`; it now steps back to a character as the sidecar does
  at levels 2 and 3, in every encoding.
- **The health probe trusts `http.ca_file` (QA round three, level0-06).**
  The probe's clients, the persona's and the fallback's alike, add the
  operator's authorities to their roots as the persona's clients do, so an
  echo of the operator's own under a private authority answers the probe.
  Its handshake was refused, and the probe went on to the confirmation
  echo, the public one by default, which then saw every proxy's address;
  that step is now logged at `warn`.
- **A hang-up at the wall time leaves the fetch whole (QA round three,
  flows-03).** A synchronous fetch that outlasts `scheduler.sync_wall_time`
  is written as a job by a task of its own, which a client that hangs up
  in that moment no longer cuts short. A cut there left either a job
  leased to nobody, whose worker began the same request again when the
  lease ran out (the site got the page twice and the job ended `failed`,
  `internal`), or a request with no job and no end.
- **A server cut off from its database stops within 55 s (QA round
  three, lock-02).** A look at the server lock answers within 5 s or
  confirms nothing; when a look made 40 s or more after the last
  confirmation fails too (45 to 55 s after it), the server stops, cuts the
  pages under way at once instead of finishing them within
  `jobs.wind_down`, and exits with code 75. This is before Postgres
  gives a silent session's lock up (about a minute) and a second server
  could take it and claim the same items.
  The look waited on the dead session until the network healed, and the
  server served on, `/readyz` ready, for 4 to 51 s beside the server that
  held the lock.
- **A scout whose robots.txt took long reads none of the site's pages
  (found by round F's gate).** A site's scout chosen inside a request was
  kept from its pages only while the pipeline's memory of it lasted, half
  a minute; a file that took 31 s to have left the scout free, and its
  open visit read the page. The request now records the scout its gate
  chose, from the store when the memory has let it go.
- **`http.max_body_bytes` bounds a browser's page too (QA round three,
  extract-07, extract-04).** At levels 2 and 3 a page was kept whole up to the
  sidecar's own 10 MB whatever the operator set, and a request's
  `max_body_bytes` above the operator's was honoured there though cut at
  level 0; a flow kept 10 MB whatever was asked. The browser path is now
  sent the request's limit, else the operator's, never more than the
  operator's, and the sidecar's flow request takes `max_body_bytes` as its
  navigation does (sidecar contract 1.9.0: an optional field).
- **A site held by its own pause is not said to want a persona (QA round
  three, level0-02).** A request or a job's item held past its patience by
  the site's pause after server errors was told `no_persona`, also at
  level 0, which has no persona: an operator sent to `kage persona list`
  found nothing wrong. It is now told `server_errors`, and level 0's wait
  for a `Crawl-delay` `crawl_delay`; `no_persona` keeps its meaning.
- **A later site a click led to is booked its own timeouts (QA round
  three, flows-04).** F162 reached a `goto` only: a flow whose click sent
  the tab to another site that never answered paused the flow's first
  site, which had answered every page, while the silent site went on
  being asked. The sidecar now names the address the tab was sent to
  that had not answered (`unanswered_url` of a page result, sidecar
  contract 1.9.0), and its timeout is that site's.
- **A proxy's `5xx` to a tunnel is the target's failed connection (QA
  round four, guard-03).** The forwarder knew a `502`, `503` or `504` to a
  `CONNECT` meant the exit could not reach the target, but noted it
  nowhere the executor reads, so the client's own failed tunnel stood as
  `proxy_failed` at every level: the proxy was blamed, the pool told, and
  the page tried on other personas as a failed proxy. It is noted now, and
  such an attempt is `connection_failed` (`navigation_failed` for a
  browser's page) with a server error's courtesy, as spec §8.3 says and
  as a tunnel that opened and broke is booked: it counts in the site's
  row of server errors, and a scout's `robots.txt` behind it is kept as
  unreachable for `robots.error_ttl`. The forwarder logs it at `info`
  with the proxy and the target. Another answer to a `CONNECT` that is
  neither a success, a `4xx` nor a `5xx` stays the proxy's failure.
- **A later site a redirect led to is booked its own timeouts (QA round
  four, sched-01).** A flow's `goto` answered with a redirect to a site
  that never answered ended with the first site's page and its 200, and
  the first site was paused for the timeout while the silent site went
  on being asked; through a click, the site that only redirected was
  paused. The sidecar now names the redirect's last hop as the address
  that did not answer, after a `goto` or a click, and the timeout is
  that site's. A shown page that answered with a server error itself is
  booked its own error, wherever it sent the tab after.
- **A robots.txt no scout could bring is never `allowed: true` either
  (QA round four, pool0-01).** level0-04's fix reached only a file kept as
  unreachable. A page refused `robots_unavailable` because the scout's
  attempt failed before the site had a say (the proxy refused the
  `CONNECT`, or could not reach the site; nothing is kept then) or its
  scout was not ready, and a page refused `robots_no_scout`, still said
  `robots: { fetched: false, allowed: true }` beside the refusal, at
  every level; so did a flow that ended on a site whose file is kept as
  unreachable. They say `allowed: false`.
- **A `type` step whose budget runs out stops typing.** The step failed
  at its `timeout_ms` (30 s by default, about 200 characters), but its
  typing went on after the flow had returned: into the page of the
  context's next request, over a retry's own keys, and a release could be
  lost and leave a key down. Typing now stops at its next key once the
  budget is over, every key down comes up on the key code it went down on,
  the keys lent for the text are given back, and the flow returns once
  that is done. A flow's `press` of a character the layout makes with a
  dead key, or has no key for, is typed as `type` types it (spec §10.5).
- **A timed-out step's input reaches no other page (QA round four,
  input-01).** A human `select` whose step ran out of time pressed its
  arrows on after the flow returned, for as many options as it had to
  cross, into the persona's next request's tab (another key's), and its
  `Enter` submitted that page's form, in both engines. Every step of a
  flow now runs with an input grant of its own and every request with one
  around it, revoked when the step's grace ends and when the request
  returns; every move, button, wheel notch and key of the persona checks
  the grant of the work that asks for it and never acts for a revoked
  one, and what a revoked step still held down is let up. A `select`
  also stops before its next key once its budget is over. Firefox's print
  shortcut for a `pdf` step goes through the same gate; an act outside any
  request is refused; a press that reaches the display after its grant
  was revoked is let up at once; and a `human: false` step's driver action
  gets only what is left of the step's time after the wait for its
  element.
- **A site's robots scout is never a session's persona there (QA round
  four, pool0-04).** The pipeline kept the scout out of every fetch of
  its site but a session's: a session for the site could be pinned to
  it, and then read the site as a person from the address its level 0
  leaves by (`kage/<version>` and a browser's pages from one address).
  A session opened for a domain is not pinned to its site's scout; a
  fetch or a job in a session whose persona is the scout of a site it
  reaches (its page, or a `goto` of its flow), or has become it since
  the session was opened, is `409 session_persona_conflict` with the
  constraint `robots.scout`, and nothing is fetched; a job's item is
  refused so when the scout was chosen after the job was accepted, and
  the pipeline itself keeps a site's scout out of a pinned attempt as
  out of any other.
- **A robots.txt nobody could ask for is asked for again a minute later
  (QA round four, pool0-02).** When the scout's attempt failed before the
  site had a say (the proxy refused the `CONNECT`, the sidecar), every
  fetch of the origin sent the scout again, and each refusal named a later
  `retry_at`. The fetches of the next minute are refused
  `robots_unavailable` with the same `retry_at`, and nobody asks, as
  spec §14 says.
- **A warm-up site carries no credentials (QA round four, api-01).**
  `personas.warmup.sites[].url` took an `https` URL with a password, which
  `kage config check` printed and every persona would have sent; over
  `http` the refusal repeated it. It is refused, and every refusal of a
  site names it by its place (`personas.warmup.sites[2]`), never repeating
  it.
- **Every `429` in the API document says it carries `Retry-After` (QA
  round four, api-02).** `POST /v1/fetch` and `POST /v1/jobs` document a
  `429` of their own, which did not declare the header every `429`
  carries; a client generated from the document now knows it.
- **A refused configuration value names its key and where it came from
  (QA round four, api-03).** The message said `"global.robots.ttl" in
  (alloc::string::String, figment::value::value::Value)` for an
  environment variable and "YAML source string" for the file. It now says
  `robots.ttl: ... (from the environment variable KAGE__ROBOTS__TTL)` or
  the file's path, and a policy file's refusal names its key without
  figment's profile.
- **A purge before 4714-11-25 BC is the caller's value (QA round four,
  api-04).**
  `POST /v1/admin/purge` with a `before` earlier than the store can
  compare failed inside it, `500 internal`; it is `422 validation_failed`
  with `field: before`. The earliest is a day after Postgres's earliest
  moment (4714-11-24 BC), because the purge also looks a day before
  `before` for fetches that never ended.
- **A crawl's refusal never repeats a seed's credentials (QA round four,
  api-06).** A seed with credentials was refused, and the problem document
  repeated it whole in `seed`. Such a seed (a user or a password, or an `@`
  in what would be its authority, with or without its scheme) is refused
  in words of Kage's own, `item` naming it, without `seed` and without the
  message of the check that refused it, which could name its user (a seed
  without its scheme reads its user as the scheme), as a fetch, a batch, a
  flow and a webhook refuse one.
- **A CORS origin is written as a browser sends it (QA round four,
  api-07).** An origin in upper case or with its scheme's own port (`:443`)
  was taken without a word and matched nothing a browser sends. It is
  refused at load with the form that would, as F136 refuses a wildcard.
  **Upgrade note:** a server whose `server.cors_allowed_origins` holds
  such an entry no longer starts; write it as the message says.
- **The forwarder's refusal of a credential names its caller as every line
  does (QA round four, guard-01).** F211's line wrote the persona as
  `Some(PersonaId(..))` and a plain client as `None`; it writes `persona`
  with the id, `proxy` or `plain` for a plain client. The http client's
  debug lines write their `host` as the host, not `Some("..")`.
- **G3 reaches a private webhook receiver (QA round four, guard-04).** A
  webhook on a port the browsers refuse (`:25`, `:025`) was accepted and
  posted to when its origin was listed in `webhooks.private_origins`,
  which skipped the guard and with it the port check. It is `422
  ssrf_denied` whatever list its origin is on, and an origin of either
  list on such a port is refused at load. **Upgrade note:** such an origin
  stops a server from starting.
- **A domain a reload adds is labelled while room is left, and the
  server says when it is not (QA round four, obs-01).** A domain a policy
  reload named after the `domain` label bound filled was counted as
  `other`, with no breaker threshold, until a restart, and nothing said
  so. A reload now names its domains at once while room is left, logs a
  warning naming how many got none and the first, and the spec, the
  example configuration and the observability runbook say what `other` is
  and that the next start gives them their labels.
- **The `no_persona` row of the fetching runbook says when to ask again
  (QA round four, sched-02).** It said "a minute on" when every proxy is in
  backoff; since F156 `retry_at` is the first backoff's end, else a minute
  on when nobody knows.
- **Chrome names a key lent after its first key (QA round four
  typing-01).** A character the layout lacks is typed on a spare key lent
  before the text (browser-07), but Chrome reads the display's key map
  only at its first key and when the display announces a new keyboard: a
  key lent after any key before (a `select`'s arrows, an earlier text)
  was still named `"\u0000"` with `keyCode` 0, though the field got the
  letter. Neither #88 nor #96 made or mended it; it showed or not by what
  the persona had typed before. Lending keys now announces a new keyboard
  to the display's clients (XKB's `NewKeyboardNotify`), and Chrome reads
  the key map again before the first lent key is pressed.
- **A server that may have lost its database's lock writes nothing more,
  and a cut never fails a page (QA round four lock-01).** When a cut
  between a server and Postgres healed, the job items under way were
  written `failed` with the error `internal` (no attempt recorded, though
  the site had been asked) and their jobs ended `failed`: by a server
  that had decided to stop for its lock, after a second server had taken
  the lock and started the same items again, or without any stop at all.
  The stopping server went on for 8 to 60 s: it claimed jobs, renewed
  leases, and wrote personas and sessions after the other server held the
  lock. Now a page whose outcome cannot be written because the database
  cannot be reached waits (`store`), for its worker or whoever claims the
  job next; a statement the database refuses for what it is still fails
  the item. The moment a server decides to stop for its lock it fences its
  store: the pool is closed, and no new claim, lease, item, job, persona
  or session write leaves it from then on. What was already under way on
  a connection is rolled back as the server ends its own sessions, at once
  when another server took the lock, else as soon as the database
  answers; every session of the server keeps the lock's short TCP
  keepalives and a 60 s TCP user timeout, so Postgres ends what the
  network cut off of it about a minute after it last answered. The server
  exits within 20 s. Its exit message says when it stopped writing, and
  whether its sessions were ended, not that it stopped before another
  server could take the lock. A cookie jar that cannot be read on a cut is
  an attempt never made, not the page's failure.
- **A stopped server's own session no longer refuses the next one (QA
  round four lock-02).** After a stop for the lock whose cut then healed,
  the restarted server was refused five or six times, for 10 to 16 s, as
  "another kage server is running", by the stopped process's own lock
  session. A server that stops for its lock now ends its own sessions in
  the database on its way out (`application_name` `kage <id>`) when the
  database can be reached, and says whether it could.
- **A short cut no longer stops the server (QA round four lock-04).** A
  28 s cut over one look stopped the server 7.7 s after the network
  healed, its own session still holding the lock: the looks after the
  heal queued behind the one the cut held up. A look that confirmed
  nothing now has the next one take the lock again on a new connection,
  ending the server's own stuck session; a cut that heals within 30 s
  never stops a server.
- **The lock's series are scraped during a cut, and their alert can fire
  (QA round four lock-03).** The runbooks and spec §20 still said that a
  look into a cut hangs while the server serves on, and proposed an alert
  at an age above 60 s, which could never fire: the server stops at 45 to
  50 s, and no scrape carried the series during a cut. The metrics
  listener now leaves out what it reads from the database after 2 s and
  serves the rest, and `KageServerLockUnconfirmed` (age above 30 s at a scrape) ships
  in the alert rules.
- **A redirect's hop names only what it left (review of #95, QA round
  four sched-01).** A way back taken while a redirect was still under way
  made the page that came back name the abandoned navigation as its
  `unanswered_url`; the hop now names its target only for the page it was
  sent on from, and a `back` drops it and goes back (the driver's word for
  the redirect it broke off failed the step, though the browser went back:
  Firefox's `back` there now passes; Chrome's still fails until QA round
  four flow-01, a read during a navigation under way taken for a stuck
  page); a navigation started while another
  redirect was still under way left the page the tab shows, and its last
  hop is named. A page the way back brought back names nothing it was
  once sent on to (on Chrome, a driver's click waits for its navigation,
  and the way back named the click's address), unless its own script sent
  the tab on since. A redirect to `file:`, `data:` or `javascript:` is not
  named (and an unanswered address with no host falls through to the
  page's own address in Kage, where it made the request's first site be
  booked); nor is a redirect that led back to the page the hop left.
- **The QA sweep leaves the stacks as it found them (QA round four,
  F245).** A repro that left a stack of its own up kept it running until
  it was brought down by hand (round two's pool-03; the round names round
  three's api-08 with it), and one that took the shared stack down would
  have left every later one without it. `tests/qa/sweep.sh` now brings
  down whatever a repro left up and brings the shared stack up again
  before the next repro, each time with a `note:` line in its summary,
  and names its stacks after its process id (or `SWEEP_TAG`), so that
  two sweeps at once never take down each other's. Round three's api-09
  needs a stack that is up though its second line says `own-stack`:
  `sweep4core.sh` runs it on a fresh one, and `infra/api/nopool.sh` says
  so when no stack is up. `container/pull4.sh` pulls kage and Chromium
  2.0.2 before the firewall (`QA_PULL_RELEASES=0` leaves them out;
  `build-202.sh` builds Firefox 2.0.2), and the sweep does not run round
  three's ops-02 and ops-03 without the three images: it says `NOT-RUN`
  where they printed `NOT-REPRODUCED` for an old stack that never came up.
- **What a replaced scout's address may have said (QA round four,
  F247).** Spec §25 said that an address that sends `kage/<version>` to
  a site never reads it as a person, with no exception. It now says so of
  the site's plain exit and scout under the pool, and that a scout that
  was replaced (`POST /v1/admin/sites/{site}/scout`, or its persona
  retired) may have said `kage` at level 0 and reads the site like any
  persona from then on, as `levels-and-egress.md` now says too.
- **A key's carried fetches in the API document (F254).** The `429` of
  `POST /v1/fetch` now says that carried fetches are counted when a fetch
  is accepted, so a key may hold up to `max_open_carried_per_key +
  max_concurrent - 1` (23 with the defaults), as the spec, the API
  runbook and the example configuration say.
- **What is measured of a key lent at the press (review of #105, F239).**
  Spec §10.4 and the Chromium runbook said that Chrome names a character
  past the twelve spare keys `"\u0000"` and holds it 1 to 51 ms. That was
  measured before a lent key announced a new keyboard (#105), and lending
  the key at the press announces one too now: both say it was measured
  before #105 and is not measured since, and that giving a text's spare
  keys back announces a new keyboard as well (giving back the key lent at
  the press does not). The Firefox runbook's 4 to 44 ms says the same.
- **A target the host's own connection could not reach is the target's
  failed connection (F246, guard-03's road without a proxy).** Under
  `egress.mode: direct`, and for level 0 from the host, a target none of
  whose addresses answered, or whose name had none, was answered with the
  forwarder's bare `403` and noted nowhere, so the client's failed tunnel
  stood as `proxy_failed`: the host's connection was blamed as a proxy
  and reported to the pool. The forwarder now notes it as it notes a
  proxy's `5xx` for a target and logs it at `info`; the attempt is
  `connection_failed` (`navigation_failed` for a browser's page) with a
  server error's courtesy. Under `security.resolve_on_host` a name with no
  address stays the guard's refusal, `ssrf_denied`.
- **A redirect whose `Location` does not parse is one outcome (F242, QA
  round four guard-02).** A `Location` such as `http://host:99999/x`,
  `http://[zz]/x`, `http://:8091/x` or a `%zz` host was `ssrf_denied` at
  level 0 and in Firefox, but `navigation_failed` in Chromium, where it
  counted toward the site's server-error pause: Chrome refuses such a
  redirect before its debugger hears the answer, so the capture named no
  hop. Chrome's `net::ERR_INVALID_REDIRECT` now stands for that hop, and
  the chain check refuses it: `ssrf_denied` at every level and in both
  engines, nothing kept, nothing against the site. The parity suite pins
  what each engine reports of such a redirect.
- **What a proxy sent while Kage stopped is counted (F251).** The fetch
  end-to-end test once found Kage's count 45 bytes short of the proxies':
  an empty `403` to a `CONNECT`. A process that stopped dropped the
  forwarder's connections at once, so a proxy's answer on its way was
  never read, and a chunk a client no longer took was not counted. The
  forwarder that stops now takes no new connection, stops reading its
  clients, opens nothing new (no connection to a proxy or a target, no
  request written) and reads what its proxies still send for at most 2 s;
  what comes from a proxy counts once read, and a request body as it is
  written, so one cut off counts as far as it went. A server whose store
  is fenced does not wait: it writes no count, and its browsers keep the
  whole bound they have to close in.
- **A killed server's browser leaves through no forwarder (F241, QA round
  four lock-05).** A server killed while a page was read, and started
  again at once, relayed the navigation of the browser it left open in
  its sidecar: a persona's credential is made from the master key and is
  as good after a restart, and the site was asked for the page of a job
  cancelled meanwhile. A forwarder now relays a persona's browser only
  once its own process owns the persona's context: it opened it, or took
  it up and found it running nothing, or waited until what the killed
  server left running on it was over (a warm-up visit or a self-test
  waits meanwhile); a sidecar that cannot say what the context runs
  leaves it unowned (each probe of it takes at most 5 s), and the attempt
  gives up `context_busy` at its bound. Until then the browser's traffic
  gets a refused route's bare `403` (a plain request no answer), logged
  at `info` once a minute per persona. A persona's http client has a token
  of its own now, relayed always; the browser's is unchanged, so contexts
  open before the upgrade are taken up after it. The fetch end-to-end
  test's latency measurement, which made a persona's credential itself,
  measures through a plain client's exit of the same proxy instead.
- **The keyboard's announcement, after #105's review (F239).** A new
  keyboard is announced with one XKB request for a key code range one
  shorter than the keyboard's, which the server keeps; the second request,
  for the range as read when the input opened, changed nothing and could
  have widened a keyboard whose range had changed since. A connection for
  the announcement that could not be opened once, or broke, kept the
  display from hearing of any later lending for the rest of the persona's
  context; it is opened again at the next lending, and only a display
  without XKB, or one that refuses the extension or the request (an X
  error, such as `BadAccess`), is left alone for good (a refusal of the
  extension was taken for a broken connection and tried again at every
  lending, up to the review of #115), with a warning in the log, once.
  The parity case of typing-01 compares the lent keys letter by letter,
  so that a fast hand's overlapping keys do not fail it.
- **A key given back is not lent again before it is reset (F252, its
  first part).** Giving back the keys a text was lent freed them at once
  and set them to no symbol a moment later: a typing that started in
  between (a stopped step's late give-back and the next step's text) was
  lent the same key, and the reset took its character away, so the key
  typed nothing. A key on its way back is now held back from lending until
  it has no symbol; a text that starts meanwhile gets another spare key.
  The one key lent at the press, past the spare keys, is held back the
  same way while it is reset (the review of #115), and the plan of a text
  treats each lent character as a key of its own whichever key it gets,
  so that its draws do not depend on how many spare keys are free.
- **Typing as a person of the persona's keyboard types (QA round four
  typing-02, typing-04, the browsers report's proposals; F244).** A
  `\r\n` in a typed text was two `Enter`s, and a text area got an empty
  line the text does not have; it is one. A typo's wrong key came from a
  table of German QWERTZ neighbours by character on every layout (on a
  French persona `y` for `s`); it is now a key next to the one meant on
  the persona's own keyboard, on the same level. The table is the keys'
  that the German letters stood for, so a German persona's typos are the
  ones they were, draw for draw; a letter on a key the table does not
  have (`m` on AZERTY) is typed without typos. A capital lent a key
  (`Ñ`) was typed without `Shift`; it is lent its small letter's key,
  which carries both, and typed with `Shift`, also where the small letter
  has a key of its own (`Ç` on AZERTY and the Swiss keyboard: `ç` keeps
  its key). `^`, the grave accent and `~` where the layout has them only
  (`~` on Portugal's layout)
  as dead keys were typed on a lent key; they are the dead key and the
  space bar, as a typist there types them. A `select` chosen by the
  keyboard pressed its arrows each as the last came up, the first one
  within milliseconds of its click. A key right after another of the
  hand's keys (also the first after a typed text) now keeps a key interval
  from it (60 to 220 ms around the persona's median); the same key tapped
  again comes 140 to 300 ms after its last press (around the persona's
  median key interval plus 70 ms) and 15 to 45 ms after its release (a
  chord again, `Shift+Tab`, after its last key comes up); a
  key after the mouse (a click, the wheel) comes 250 to 700 ms after it
  (around 330 to 560 ms by the persona's Fitts intercept), as the hand
  goes to the keyboard, a typed text's first key too. Both are drawn again
  outside their bounds rather than clamped, so that none piles up on a
  bound. A key after a key draws its gap and its release's wait, one after
  the mouse the way to the keyboard (a text's after its plan, so a text is
  planned as it was), so the later draws of a flow with such keys moved;
  the motor profile and its id are unchanged.
- **Camoufox composes dead keys (the review of #115).** The build turns
  `focusmanager.testmode` on, as Playwright does: Firefox never gave its
  input method the focus, and a dead key and the letter after it arrived
  apart (`´`, `e` as `e`). Every letter a dead key makes was
  typed on a lent key with no `code`, which no keyboard has: on a Quebec
  persona `à`, `è`, `ù`, `ç`, `ê` in every sentence, on a French one `ê`,
  `â`, `î`. The preference is now off, the engine also gives the window
  the display's focus at launch, after every fresh tab and when a window a
  page opened closes, as a window manager does (at its best: a window that
  goes first, or none shown, is a warning in the log, never a failed
  launch), and Firefox types
  such letters as the dead key and the letter, with the events of Firefox
  on Linux (`Dead`, then the letter's key named as the plain letter).
  `document.hasFocus()` is `true` on a page nobody touched.
- **Polish, Czech, Romanian and Baltic letters on their keys (the review
  of #115).** The X symbols of Latin-2, -3 and -4 (`aogonek`, `lstroke`,
  `abreve`, …) were not known but for `š` and `ž`: `ą`, `ć`, `ę`, `ń`,
  `ś`, `ź`, `ż` on the Polish layout were typed with dead keys instead of
  AltGr, `ł` on a lent key, and `ă` on the Romanian standard layout with
  a dead breve. They are typed on their keys.
- **A persona types on the keyboard of its language and country (QA
  round four typing-03, F243).** The display's layout followed the
  locale's country where it had one in its table, else the language: a
  Quebec persona (`fr-CA`) typed on France's AZERTY (`a` on `KeyQ`, `é`
  on `Digit2`), Swiss French and Italian personas on Swiss German, and
  Luxembourg's French on AZERTY. The language and the country now decide
  together: `fr-CA` types on Canadian French (`ca(fr)`, QWERTY, `é` on
  `Slash`), `fr-CH`, `it-CH` and `fr-LU` on Swiss French (`ch(fr)`),
  Spanish of Latin America on `latam`, `pt-BR` on ABNT2, Romanian on
  `ro` (it was `us`), `de-LI` on Swiss German, `es-US` on `latam`,
  `lb-LU` on Swiss French, each Windows' default for the locale. A persona
  that claims Windows or macOS types on Windows' default where it differs
  from Linux's: Romanian on the standard layout (`ro(std)`). A script in the
  locale (`sr-Latn-RS`) was read as its country; it is skipped. A
  layout's variant reaches `setxkbmap` as `-variant`. The layout is not
  stored (ADR 0015, owner decision 2026-12-19): the personas of these
  locales type on their new keyboard from their next context on.

### Changed

- **A key may have 100 sessions open (F264).**
  `sessions.max_open_per_key` (new, at least 1): past it `POST
  /v1/sessions` for a new session is `429 sessions_limited` (a new code)
  with `open_sessions`, `max_open_sessions` and a `Retry-After` of a
  minute, counted in `kage_api_refusals_total{code="sessions_limited"}`.
  Nothing bounded them before. Upgrading: a caller that keeps more open
  ends those it no longer needs (`DELETE /v1/sessions/{id}`), or the
  operator raises `sessions.max_open_per_key`. Naming a session that is
  open is never refused, also when a key has more than that at the
  upgrade, and one that ended or expired is not counted.
- **A key's carried fetches are counted from an index of their own
  (F250).** Every fetch the cache does not hold counts the key's fetches
  carried on as jobs that are under way (`jobs.max_open_carried_per_key`);
  that read every job of the key the retention kept. Migration 0021 adds
  a partial index on `jobs (api_key_id)` with the query's own predicate
  (`origin = 'sync_overflow'`, queued, running or paused), and the
  count reads only it.
- **Durations are at most ten years (QA round three api-08).** A duration
  over `3650d` (`87600h`) in the configuration or in a policy file
  (`robots.ttl: 5000d`, `cache.max_ttl: 4000d`) is refused. Check yours
  before upgrading: a configuration with one no longer starts (`kage config
  check` names the key), and a policy file with one is refused at start,
  or on a reload, where the last good policies stay in force.
  `artifacts.retention_days`, `jobs.retention_days` and
  `personas.upgrade_backup_days` are at most 3650 likewise.
- **A job's page whose fetch panicked fails (QA round three api-08).**
  Such an item ends `failed` with the error `internal` (the log has the
  cause); it was taken for a stop of the server and queued again at once,
  so it panicked again with every turn.
- **A CORS origin is written as a browser sends it, and no webhook origin
  names a port the browsers refuse (QA round four, api-07, guard-04).**
  Check yours before upgrading: a `server.cors_allowed_origins` entry in
  upper case or with its scheme's own port (`https://Console.Example.org`,
  `https://console.example.org:443`), and a `webhooks.allowed_origins` or
  `webhooks.private_origins` entry on such a port (`:25`), no longer
  start the server; `kage config check` names the entry by its place and,
  for a CORS origin, the form to write. Such entries matched nothing a
  browser sends, or let a webhook be posted to a service that is no web
  server.
- **A key may have so many fetches carried on as jobs open (QA round four,
  api-05).** `jobs.max_open_carried_per_key` (20, new): past it a key's
  next `POST /v1/fetch` is `429 jobs_limited` when it is accepted; a
  client that lets fetches outlast the wall time on a site that does not
  answer should expect it and wait `Retry-After`.
- **A database out of reach before the site was asked is `503
  unavailable`, not `500 internal` (QA round four lock-01).** A
  synchronous fetch whose site's scout or cached result could not be
  looked up, and a `POST /v1/jobs` whose session's persona could not be
  checked against the sites' scouts, because the database could not be
  reached, answered `500 internal`. Nothing was asked of the site: they
  now answer `503 unavailable`, and the same request may be sent again
  later. A database lost while a page is fetched still answers `500
  internal`, since the site may have been asked already. A job's item
  whose session's persona could not be checked waits (`store`), and one
  the server's stop reached ends `stopped`.

- **The README, shorter and drawn.** Its prose is about 40 % shorter, with
  the same facts, and figures take the place of its tables: a logo, the quick
  start, how a fetch travels, the levels, where requests leave from, what a
  result holds and the live scores. Each figure comes in GitHub's light and
  dark theme, and what moves in them holds still for a reader whose system
  asks for reduced motion. They are drawn once in `docs/assets/readme/src/`;
  `node scripts/readme-figures.mjs` writes both themes, and `just lint-docs`
  fails when one is stale or the README names a figure that is not there.
  A square icon, the logo without its wordmark, is drawn the same way. The
  details the README no longer repeats are in the runbooks it links.

- **A pull request's CI run is half as long and runs every test (F224,
  F58).** The sidecar's suite runs once, under coverage, in five parts side
  by side; it ran twice, one browser after the other. The two published
  images are built once and the end-to-end scripts run on them in four legs; Rust's coverage
  runs beside its tests. `ci-ok` is still the one required check, waits for
  every part, and no longer passes when one was skipped. The mutants of a
  pull request are those of the lines it changes (`just mutants-diff`), and
  a release scans each image before it pushes it, not after
  (`docs/runbooks/repo.md`, "Why the suites are split").
- **The live http self-test passes over a proxy that opens no tunnel
  (F152).** It tries another, up to two times a profile, and says which did
  not answer, by place and country. One dead proxy failed the night though
  nothing was wrong with the fingerprint.

### Added

- **Two reasons: `server_errors` and `crawl_delay`.** A synchronous
  fetch's `reason`, a job's `paused.reason` and
  `kage_scheduler_refusals_total{reason}` name the site's own pause after
  server errors (its 5xx and timeouts in a row, at any level; nothing of
  Kage's is wrong) and level 0's wait for the `Crawl-delay` of the site's
  enforced `robots.txt`, each with when to ask again. They were
  `no_persona` (level0-02); the runbook's reasons table says what to do
  about each: wait, or nothing.

- **A daily scan of `main`'s images (F220).** `image-scan.yaml` builds the
  three images from `main` every morning and runs `just scan-images` with
  `.trivyignore`; a fixable HIGH or CRITICAL finding that is new, or an
  accepted one past its review date, fails it before a tag is pushed
  rather than at release (`docs/runbooks/repo.md`, "Daily image scan").
- **The server's lock is a metric (QA round three lock-02).**
  `kage_server_lock_held` (1 while the latest look found this server
  holding its database's lock) and
  `kage_server_lock_confirmed_timestamp_seconds` (when it last did) show
  a server that serves on a lock it cannot confirm; nothing but the log
  said so. Watch the age at a scrape, `timestamp(m) - m` for `m` =
  `kage_server_lock_confirmed_timestamp_seconds` (spec §20,
  `docs/runbooks/observability.md`).

### Security

- **A page could stop the Chromium sidecar (F286; v1.0.0 to v2.0.4).** A
  page opened a tab to an address that never answered. When the request
  ended and Kage closed its browser context, the pinned driver (patchright
  1.63.0) rejected a promise it never awaits (F218), and Node ended the
  sidecar's process, logging `ProtocolError: Protocol error
  (Network.setCacheDisabled): Internal server error, session closed`. The
  page could open the tab by a link with `target="_blank"`, a link with
  `rel="noopener"`, or `window.open`. Docker restarted the container, and
  every request that sidecar held failed. Any site a persona visited could
  do it. No data of another request, key or persona was exposed, and the
  Firefox sidecar was not affected. The engine now gives that promise a
  handler before the browser opens its first tab, and closes such a tab
  with its request (#125, #126, #127; F280). The driver package is
  unchanged. This entry was added after the release, whose notes said it
  first.
- **The ports the browsers refuse (F57, the security review's G3).** The
  SSRF guard refuses the 82 ports Chromium and Firefox refuse to connect
  to (the Fetch standard's bad ports: 21, 22, 25, 110, 143, 6000, 6667, …)
  on every road: a URL naming one is `422 ssrf_denied` at every level, a
  redirect hop to one is `ssrf_denied`, and the forwarder refuses a tunnel
  to one. Level 0 and level 1 could send an HTTP request through an exit
  to a mail, shell or chat server's port.
- **The forwarder relays what it checked (F57, G5).** The request target
  that goes to the persona's proxy is the one the forwarder parsed and
  judged: the `host:port` of a tunnel and the serialized URL of a plain
  request, the host in its normal form; it relayed the client's own text,
  which a proxy that parses otherwise could read as another host.
- **A key's open jobs are bounded (F57, the security review's L2).** A key
  may have `jobs.max_open_per_key` (20) jobs queued, running or paused and
  `jobs.max_queued_items_per_key` of their items waiting, the new job's
  included, a crawl's `max_pages` counted from its acceptance; past either,
  `POST /v1/jobs` is `429 jobs_limited` with the counts, the bounds and a
  `Retry-After`, nothing stored, counted in
  `kage_api_refusals_total{code="jobs_limited"}`. The same `Idempotency-Key`
  sent twice at once is still one job and a replay. One key could queue
  jobs without end, up to the global limits only. So are its fetches
  carried on as jobs (QA round four, api-05): a key may have
  `jobs.max_open_carried_per_key` (20) of them open (`origin:
  sync_overflow`), and while it has as many its next `POST /v1/fetch` is
  `429 jobs_limited` with `open_carried`, `max_open_carried` and a
  `Retry-After`, counted when the fetch is accepted, before anything is
  fetched or spent (fetches still within `scheduler.sync_wall_time` are no
  jobs yet, so a key may come to `max_open_carried_per_key +
  max_concurrent - 1`, 23 by default); its way out is to wait for one to
  end or end one, `POST /v1/jobs/{id}/cancel`. The refusal is counted in
  `kage_api_refusals_total{code="jobs_limited"}` too. They are not counted in `jobs.max_open_per_key` nor
  their items in `jobs.max_queued_items_per_key`: those counted them,
  though nothing held them there (6 open with a bound of 1), and told a
  client that never made a job `jobs_limited`. Upgrading: left unset,
  `jobs.max_queued_items_per_key` is twice `jobs.max_items` and at least
  20 000, so a configuration that raised `jobs.max_items` still starts; one
  that sets it below `jobs.max_items` is refused.
- **The `domain` label is bounded (F57, L3).** The first
  `server.metrics_max_domains` (500) distinct domains since the start have a
  `domain` label of their own in every metric that carries one, the domains
  the policy files name first; every later domain is counted under `other`. A key that asked for many hosts grew
  the series of `kage_requests_total` and `kage_attempts_total` without end.
- **The sidecars no longer mount the stored results (F57, V1).** Their files
  are on a volume of their own, `sidecar-files`, mounted at
  `/var/lib/kage/artifacts/sidecar` in both sidecars and in kage; no sidecar
  mounts the `artifacts` volume, so a browser that was taken over cannot
  read or delete other requests' stored results. `just hardening` refuses a
  sidecar with any other volume. Compose creates the volume at the next
  `docker compose up`; a file a sidecar wrote at that moment and kage had
  not yet taken is lost with its page's screenshot or PDF.
- **RUSTSEC-2026-0459 is fixed (`libsqlite3-sys` 0.40.0).** The advisory
  names C SQLite's CVE-2026-119375; sqlx 0.9.1, and `sqlx-cli` 0.9.1 with
  it, allow `libsqlite3-sys` 0.40.0, which bundles SQLite 3.54.1. The
  crate is only an entry of `Cargo.lock` (sqlx's SQLite driver, which
  Kage never enables), so no binary built or linked it, and it is no
  longer ignored. Two changes of sqlx 0.9.1 reach `database.url`. A
  `hostaddr` (or `PGHOSTADDR`) is the address connected to, while `host`
  stays the name TLS verifies and sends, as in libpq; it was taken for
  `host` before. And a URL that names no user, with no `PGUSER`, now
  connects as the process's own user name (`nonroot` in the kage image)
  where it connected as `anonymous`: such a URL authenticates as another
  role than before, so name the user in the URL.
- **RUSTSEC-2026-0440 is fixed (`astral-tokio-tar` gone).** The test
  suites move to `testcontainers` 0.29.2 and `testcontainers-modules`
  0.16.0, which pack the archives they exchange with Docker with `tar`, so
  the unmaintained `astral-tokio-tar` left `Cargo.lock` and is no longer
  ignored. It was never in a shipped binary.
- **Five advisories against the lockfile, fixed by patch releases.**
  `just deny` failed on them from 2026-11-20. `url` 2.5.9 fixes a stack
  overflow in `Url::origin()` on nested `blob:` URLs (RUSTSEC-2026-0592).
  `serde_json` 1.0.157 fixes a stack overflow when a `Value` is parsed from
  untrusted input, a `RawValue` read from a map without validation, and a
  non-UTF-8 error message (RUSTSEC-2026-0650, -0649, -0659). `cookie`
  0.18.4, under wreq, fixes nonces of private cookies repeating after a
  fork (RUSTSEC-2026-0594); its `private` feature is off in Kage. With them,
  `serde` 1.0.230 and `pin-project-lite` 0.2.19 replace yanked releases.
  `url` 2.5.9 also percent-encodes `^` in a path, as the URL Standard and
  browsers do, so a link in a result reads `/a%5Eb` where it read `/a^b`.
  Both spellings already named one address when Kage compares links.
- **The `zstd` 0.13 exceptions are gone (F91).** `zstd` 0.13.4 and
  `zstd-safe` 7.4.0, under `wreq-util`'s TLS certificate decompression,
  fix RUSTSEC-2026-0391, -0398 and -0403, accepted since 2.0.1, and the ten
  "unsound" advisories of `zstd-safe` 7.3.0. `rustix` 1.1.6 fixes
  RUSTSEC-2026-0486 (unsound).
- **The kage image's runtime base moves to Debian 13.8.** The distroless
  `cc-debian13` build it was pinned to had five HIGH findings in `libc6`,
  `libssl3t64`, `libzstd1` and `zlib1g`, and the image scan failed once the
  accepted `zlib1g` exceptions expired on 2026-11-21. The new digest has
  Debian's fixes, and `.trivyignore` holds no exception.
- **The sidecar's dev tooling, past its advisories.** `vite` 8.3.8 (its
  development server was open to remote code execution below 8.3.7,
  GHSA-p4f5-76q4-ffq7; Kage runs vite only under vitest), and through
  overrides `cross-spawn` 7.1.2 (three advisories on Windows, one critical),
  `minimatch` 11.0.13, `glob` 14.0.9 and `semver` 7.8.6. None of them is in
  an engine image's running code.
- **RUSTSEC-2026-0543 and -0555 are accepted (`chrono`, `chrono-tz`
  unmaintained).** Their maintainer wound them down in favour of `jiff`; the
  advisories name no flaw and no release fixes them. `chrono` carries every
  timestamp of Kage, so leaving it needs an ADR. Ignored until 2027-03-31
  (`docs/security-review.md`).

## [2.0.4] - 2026-11-07

### Fixed

- **Firefox's result headers are the lines the site sent (F190).** Its
  driver split every value at its commas, so `Date` and `Last-Modified`
  came as two headers each (`Tue` and `03 Nov 2026 ... GMT`) and a list as
  one header per item; the pieces are one line again, as Chrome reports
  them (QA round two, left-03). A comma the site wrote without a space
  after it comes back with one: the driver no longer tells the two apart
  (spec §16.5).
- **A page a browser revalidated is reported as the page it shows, in both
  engines (F178).** Chrome reported `200` with the 304's few headers, no
  `Content-Type` among them; Firefox reported `304`. Both now report the
  kept page's status and its head brought up to date by the 304's fields:
  Chrome as its debugger announced it, Firefox from the heads the engine
  keeps in the persona's profile (`kept-heads.json`, at most 300 pages, 30
  days, no `Set-Cookie`). A Firefox page whose head is not kept is the
  wire's `304` with its own fields, never a guess (tls-02; spec §16.5).
- **Chrome says the status of an empty error answer it replaced with its
  own page (F204)**, from its debugger, as Firefox does since F189: an
  `https` site's empty `403` is the site's `forbidden` on Chrome too, and
  over plain `http` nobody's block in both engines (spec §8.3, §10.2).
- **A page that sends the tab on before its `load` to an address nothing
  answers ends at once on Firefox (F200).** A script or a form that sent
  the tab to an address the forwarder refused left Firefox on its own
  page, which fires no `load`, and the fetch ended only at its
  `timeout_ms` (60 s in the guard's end-to-end check, where every other
  road ends in under 6 s); it now ends there in a fraction of a second,
  `navigation_failed` where the tab was sent, so `ssrf_denied` (§19).
- **A result's `title` is the page the tab shows at the capture (F201).**
  It was the look at the page before the dwell, so a page that moved
  itself on while the persona read it kept its old title beside the new
  page's address and document; the page is looked at again after the
  dwell (spec §10.4).
- **The Firefox runbook says what a page sees of WebRTC: no candidate at
  all (F183)**, not host candidates as `.local` names; the parity suite
  now holds both engines to it (ssrf-04).
- **What a refused hop leaves in the browser is said (F138).** A hop the
  forwarder passed and the check after the fact refused (a URL with a user
  name, a public address by number) was loaded by the browser, and what
  its page stored (a cookie, `localStorage`) stays in the persona's
  profile with the origin that wrote it, as any site's state does;
  nothing of it is returned or kept by Kage. Spec §19 says so (ssrf-06).
- **A tab a page opens under Chromium's `inject: window` asks as the
  browser really is (F203, documented, not fixed).** Its first request
  leaves before the driver reports the tab, and the pinned driver offers
  no way to reach the tab sooner; spec §10.5 and the Chromium runbook say
  what was measured. The default `inject: none` is not affected.

### Security

- **Two `zlib1g` findings of the `kage` image's runtime base are accepted
  until 2026-11-21.** Trivy refused the `kage` image of the 2.0.3 release
  for CVE-2026-76844 and CVE-2026-85091 in the distroless base's `zlib1g`,
  fixed in Debian (`zlib1g` `+deb13u1`) but in no distroless build yet.
  CVE-2026-85091 is a heap buffer overflow in `gz_vacate()`; Trivy's title
  for CVE-2026-76844 names webpack-dev-middleware, while its Debian data
  lists that finding on `zlib1g` as fixed by the same update. The `kage`
  binary never loads `libz.so.1`, and the image has no shell or package
  manager, so nothing reaches the library; `.trivyignore` accepts both
  until the base carries the fix or 2026-11-21, whichever comes first.

## [2.0.3] - 2026-11-07

The tag `v2.0.3` stays where it is, with no GitHub release and no
released `kage` image: the release's Trivy step refused that image for
CVE-2026-76844 and CVE-2026-85091 in the runtime base's `zlib1g`
(2.0.4 accepts them: the binary never loads `libz.so.1`). Its
`kage-browser-chromium` image was published by digest. The tag
`ghcr.io/serpe-nt/kage:2.0.3` points at an image pushed before the
scan refused it, unsigned and unattested: do not use it; 2.0.4
replaces it.

### Fixed

- **A proxy that comes back on an address a dead proxy once had keeps its
  persona (F177).** The shared-exit check compares a probe with the
  latest probes of the other live proxies that read an address; a proxy
  that is down no longer lends the address its record kept from before
  the outage. Before, a restarted proxy that Docker or the provider gave a
  dead proxy's old address was marked `exit_shared_with` that proxy and
  its persona retired for good (QA round two, timers-04).
- **An operator's probes add no backoff cycle (F129).** `kage proxy
  health` and the admin probe look at a proxy in backoff as it is: a pass
  ends the backoff, a failure is recorded and leaves its end and its count
  alone. Before, every failed look was one more cycle, so a few probes in
  a row added minutes to an outage and spent the three cycles toward a
  replacement (sched-06).
- **Level 0 waits out a suspected outage of the pool (F193).** A site's
  plain exit whose latest probe failed is held by the outage guard as a
  persona's proxy is since F169: the request is answered
  `plain_exit_unavailable` with `retry_at`, a job waits, and the forwarder
  relays nothing through the held exit; before, a level 0 job still met
  dead exits during an outage (the review of #50).
- **After a breaker's pause level 0 goes on, and `kage_breaker_open` is
  read from the store (F126).** A plain client is refused `domain_paused`
  with the pause's end as `retry_at` while the pause runs, and goes on
  when it ends, never waiting for the trial a persona makes; before, a
  site read only at level 0 stayed refused with no `retry_at` until some
  browser request came (policy-03). The gauge is read from the stored
  breakers at every scrape: it survives a restart and is 0 when the pause
  ends, so `KageBreakerOpen` follows the pause (secrecy-03).
- **An attempt through a proxy nobody answers for fails within seconds
  (F159).** The forwarder looks up a proxy's name within five seconds and
  refuses a proxy it could not reach at once for fifteen seconds, so a
  browser's second try of the tunnel costs nothing; in the QA world an
  attempt through a stopped proxy took 40 s.
- **The log names a proxy by its id (F153).** "proxy added to the pool",
  "proxy retired" and the replacement lines carry the proxy's host and port
  at DEBUG only, and an alert's details in the log have the host, port and
  exit address `[redacted]` at INFO and above; the nightly's public log
  printed the pool's addresses.
- **Grafana's trace search by service works (F176).** The profile's Jaeger
  is pinned to 2.20.0, the last release with the v1 search Grafana's Jaeger
  data source sends (2.21.0 removed it and no Grafana release searches
  through v3 yet), and the data source's v3 toggle is off; with 2.22.0
  Explore's search answered `404` (timers-01).
- **No seed in a trace, and a missing scope is counted (F182).** The
  attempt's log line, which leaves with its span as an event, no longer
  carries the attempt's seed (timers-03; the seed stays in
  `attempts.seed`). `kage_api_refusals_total{code="scope_missing"}` counts
  the `403` it names (timers-02).
- **Observability's small items (F144).** The sidecars' event loop series
  carry `engine`, so the merged exposition holds each once (secrecy-06); a
  sidecar's lines of a traced request carry `span_id` (secrecy-07) and are
  in Kage's shape: `timestamp`, `level` in upper case, `fields.message`,
  `request`, `persona` (secrecy-08); spec §20 lists the sidecars' families
  and labels (secrecy-09); `RUST_LOG` and `LOG_LEVEL` reach the services of
  the shipped compose file (secrecy-11); a redirect target a site sent is
  logged by its origin only, never its query (secrecy-12).
- **The sidecars' counters exist from zero (F150).**
  `sidecar_context_opens_total`, `sidecar_context_closes_total`,
  `sidecar_browser_recycles_total`, `sidecar_selftests_total` and
  `sidecar_flows_total` are exported at zero for every result and reason
  from the start, as Kage's own are since F110, so `increase()` counts the
  first event.

- **The engine images take Debian's security updates at build.** On
  2026-11-05 Trivy refused both engine images for CVE-2026-109518 in
  `apt` 3.0.3 (fixed in 3.0.4) while the pinned base image, and the
  newest build of its tag, still carried it. The runtime stage of
  `sidecar.Dockerfile` now runs `apt-get upgrade` after its
  `apt-get update` for both engines, so a rebuild carries the
  distribution's security updates for the base layer as it already took
  the current point release of the packages it installs; nothing
  fingerprint-critical moves.

- **After a block the retry leaves from another /24 and another
  autonomous system whoever is ready first** (F168; QA round two's
  pool-01). Each persona waits its own pause before a retry, at its own
  pace, and the planner compared only the personas whose pause was over,
  so the fastest persona took the retry whatever its address: with five
  proxies in three /24s and four autonomous systems, nine of nine blocked
  requests went on from the blocked persona's /24, or from its system
  while personas of others were untried. The rule of spec §8.2 and the
  score now run over every persona that could take the retry once its
  pause is over; a tie is drawn from the retry's own seed, and the retry
  waits for the pause of the one drawn, never longer. A persona that is
  busy, cooling, at its cap or asleep is not waited for, and the
  neighbour of the blocked persona takes the retry when nobody else is
  left; a visitor of the site in the blocked /24 no longer takes it while
  another can.
- **A suspected outage of the pool pauses jobs instead of failing them
  on dead proxies, and `KagePoolUnavailable` fires for it** (F169, F151;
  QA round two's pool-02). In a pool of four or more the outage guard of
  spec §7.3 freezes the failure counters while more than half of the
  pool fails its latest probe, so no proxy reached backoff, every
  persona stayed ready, and a batch sent during an outage of every proxy
  was `failed` `proxy_failed` within half a minute, its sync fetch
  `proxy_failed` with no `retry_at`; the gauge `kage_proxy_state` kept
  such a pool `healthy` and the alert could not fire. While the guard
  holds, a proxy whose latest probe failed is now held as one in backoff
  until a probe of it passes: its persona is not ready, a job is
  `paused` with `no_persona` and resumes by itself (F107), a synchronous
  fetch is answered `no_persona` with `retry_at`, the proxies whose probe
  passed go on carrying, and the gauge counts the held proxies as
  `backoff`, republished after every probe while the guard holds or is
  lifted.
- **A flow's later site keeps to its `domain_concurrency` while another
  persona visits it** (F188; QA round two's left-01). F101's hold on a
  flow's later site counted pages in flight, not visits, so while
  another persona's visit of a site with one seat was open, a flow's
  `goto` read it from a second address at once (a batch item of the same
  site waited, as it should). A persona that is not visiting such a site
  now waits for a seat as a page of the site does, until enough of the
  other visits are over; a visitor of the site may take the flow at
  once, and a synchronous flow goes past the seats only for a visitor's
  break that does not end within `visitor_wait`.
- **With `security.resolve_on_host`, every name is resolved on every road
  (F57, the security review's G1).** QA round two found that a public
  page's redirect, meta refresh, script or self-submitting form, or a
  flow's click, sent a browser to a name of the operator's network, the
  forwarder relayed it by its URL alone, and the private page came back
  `ok` with its document kept, in both engines at levels 2 and 3, while
  the same name asked for directly was `422 ssrf_denied` (ssrf-01). Under
  the setting the forwarder now looks up every name it relays through a
  proxy, a browser's own requests and a scout's reads included, and
  refuses one with an address in a denied range, or with none, before the
  proxy is asked; the refusal is the guard's, so the attempt ends
  `ssrf_denied`, never retried, nothing kept. Each name is looked up once
  and its answer kept 30 seconds; the proxy still resolves where it
  connects (G2). After the navigation the chain of a page and every page
  of a flow are resolved with the http path's own address check, so a hop
  that got past the forwarder is refused all the same. `kage config check`
  warns about a declared proxy list without the setting.
- **A browser's redirect to a scheme, and Firefox's error page, are
  `ssrf_denied` (F167).** A redirect to `file:`, `data:`, `ftp:` or
  `javascript:` ended `provider_error`, in Firefox with its own error page
  kept and tried twice (ssrf-06), and under `egress.mode: direct` a
  Firefox meta refresh to a refused name ended `soft_block` with that page
  kept and a block booked to the site (ssrf-02). A server's redirect may
  now only send a browser to `http` or `https`, any other `Location` is a
  refused hop; the Chromium engine reads from Chrome's debugger the
  redirect Chrome refuses by itself and never hands the driver, and a
  page is Firefox's error page by its document's URI as well as by its
  address. One outcome in both engines and both modes: `ssrf_denied`,
  nothing of the browser's page kept, nothing booked, no retry.
- **A level 0 redirect to another site leaves by that site's own exit
  (F166).** A level 0 fetch, or a level 0 `robots.txt`, that redirected
  to another site asked for the hop from the first site's plain exit, so
  the second site got `kage/<version>` from an address that may read it
  as a person (http-02). Each hop now leaves from its own site's plain
  exit (the site's own, else its scout's); when that exit cannot carry
  traffic the hop is not asked for at all and the attempt ends
  `provider_error` with the new reason `hop_exit_unavailable`.
- **A tab a flow's page opens is the flow's, behind its page and closed
  with it (F184).** After a flow clicked a link that opens a new tab
  (`target=_blank`), the persona's later clicks and typed text went into
  that tab, which the browser shows in front, on both engines, while every
  step reported `ok: true` on the flow's own page; with the link on
  another site the text reached that site, and the tab ran on across
  other keys' requests for up to 17 minutes (QA round two, flows-02). The
  flow's page now stays the flow's page: the sidecar puts it in front of
  such a tab again as soon as the browser reports the tab, before every
  step that acts and between a `type` or `select`'s click and its keys,
  and a step whose input could not reach the flow's page fails. The step
  names the tab's address in `opened_tabs` (sidecar contract 1.8.0, and
  the public job item's `step`), nothing of the tab is captured, every
  such tab is closed when the flow ends, and a tab a page opens outside a
  flow is closed at once (spec §10.5).
- **A self-test that read none of its pages exits non-zero on every road
  (F185).** `kage selftest browser --persona <id>` and `kage persona
  selftest <id>` exited 0 on a run that read none of its pages
  (`passed: false`, `verdict: inconclusive`), so a script that checked the
  exit status took a run that tested nothing for a pass, though `kage
  selftest browser --proxy` exited 1 since F105 (QA round two, flows-04).
  The persona's self-test commands now exit with what `passed` says: a part
  that could not read its pages or its echo is `inconclusive`, its table
  ends with a line that says what was not tested, the JSON document has a
  `verdict`, and the command exits non-zero. The hint for a missing echo
  no longer names an `--echo` that `kage persona selftest` does not have
  (spec §7.4).
- **A proxy's refusal of a target is never the site's `forbidden`
  (F189).** On Firefox a proxy that refused a plain `http://` target with
  an empty `403` made the attempt the site's `forbidden`, with Firefox's
  own error page as `dom_html`, after the whole `timeout_ms`; the persona
  cooled 15 minutes and the breaker counted a block the site never gave
  (QA round two, left-02). Chrome said `navigation_failed`. Both engines
  now end such a navigation as soon as the browser shows its own page,
  keep nothing of it, and report `navigation_failed` with the status the
  browser saw (Firefox) or none (Chrome): an empty error answer over plain
  http may be the proxy's as well as the site's, so it is nobody's block
  (spec §10.2). Over `https` only the site answers, so the status Firefox
  saw stays the site's verdict (a WAF's empty `403` is `forbidden`). A tunnel the proxy refuses with a `4xx` other than `407`
  (a provider's `403` to the `CONNECT`), which both engines reported as a
  failed proxy, now ends `provider_error` with the new reason
  `proxy_refused`, not retried: nothing against the site and nothing
  against the proxy (no setting aside, no probe), and the forwarder logs
  the refusal at `info` with the proxy and the target's host (spec §8.3).
  A `5xx` to the tunnel stays the target's failed connection.
- **A page that moves itself away under the persona's hand ends where it
  went (F192).** A page that sends the tab on at once (a meta refresh of
  `0`, a script) while the hand reads it to scroll could make a level 2
  or 3 navigation with `behavior: human` fail as `sidecar_error`: on
  Firefox the read failed with "Execution context was destroyed" and the
  error escaped the navigation as a 500 (seen in `tests/e2e/direct.sh`'s
  meta refresh check on #53's CI; a race, in production too). Such a read,
  on a page that asked for a new document, now ends the behavior there:
  the tab is given up to 3 s to load where it went, and the capture says
  where that is (a refused name is `ssrf_denied`). Any other failed read
  fails as before (spec §10.6).
- The end-to-end suite passes at any hour and across midnight (F154). Its
  worlds' personas are Germans and slept by Berlin's night under the
  shipped `active_hours: prefer`, so a job or a flow started at night
  waited for the morning (`tests/e2e/guard.sh`'s flow stayed `queued`
  until 05:42 UTC on a run at 02:00 UTC); every world now starts from the
  shipped policies with the defaults' `active_hours` at `ignore`
  (`tests/e2e/policies.sh`). The field runner's test gave its sites a
  window of 00:00 to 23:59 UTC and failed or hung near midnight: it closed
  the window before site 2, ran site 1 again "the same day" after
  midnight, or read the wall's cooldown as "the day goes on" and waited
  for 23:59; its sites now keep their days where it is noon. Each script
  of `just test-e2e` is bounded (`e2e_bound`, 20 minutes) and fails
  instead of holding a CI job until it is cancelled. Shown with the
  stack's clock moved by libfaketime, at 02:00 UTC and across 00:00 UTC
  (`docs/runbooks/repo.md`).
- The parity test of the mouse and keyboard measured a button's hold
  between when the page's listeners ran, and a page still busy after its
  load runs them late, by different amounts for the press and the
  release: a button held for 102 ms read as 5 ms on a loaded machine
  (F81). It is measured on the events' own `timeStamp`, which read 102 to
  108 ms in every run. The Chromium parity test of a paced flow counted
  the unpaced hand's mouse moves before 2200 ms from the recorder's start,
  which a loaded machine fails by drawing the page late and by telling it
  of a path in as few events as it drew frames; it is counted from the
  page's second frame, and the path is the one the hand reports.
- **The hand clicks a link at the very top of the window of a page at its
  end** (F164). The hand goes to an element once its middle is 12 pixels
  inside the window; one whose middle lay in the top 12 pixels was
  flicked further up with the wheel turned down, and a page at its end
  does not move for that, so after three flicks the hand gave up
  (`element_not_reachable`) and a crawl typed the address of a link that
  was there to click. It happened to personas with a tall window at the
  end of the crawl's reading room (1481 pixels high, the link's middle 5
  pixels from the top), in two of three gate runs of one session and once
  on GitHub. Such an element now comes down as the wheel turns up, and on
  a page that scrolls no further either way the hand goes to the part of
  an element that shows when at least half of it does. A miss logs where
  the element was and what the last flicks did.
- **A NUL character in a request is refused naming the member, never
  `500 internal` with the body in Postgres' log** (F112; QA round one's
  api-02, secrecy-10). Every body is checked as a document before it is
  read as a type: a NUL in a string or a name is `422 validation_failed`
  with the member as `field` (`url`, `actions[1].text`, `urls[1]`), on
  `POST /v1/fetch`, `/v1/jobs`, `/v1/sessions`, `/v1/admin/keys` and the
  rest; nothing reaches the store, so nothing of it reaches a log.
- **The self-test of a persona reads its body as every other endpoint
  does** (F113; api-03): `POST /v1/admin/personas/{id}/selftest` answers a
  body that does not come with `408`, a body too large with `413
  payload_too_large` as a problem, a body of another media type with
  `415`, and one that is not JSON with `400`. No body at all is still the
  default test.
- **The OpenAPI document names every status an operation answers**
  (F114; api-05, docs-02): `401`, `403`, `429` and `500` on every
  operation that takes a key, `400`, `408`, `415` and `422` where a body
  is taken, `413`, `414` and `431` everywhere, as shared responses
  (`#/components/responses/...`) that an operation's own description of a
  status overrides. `GET /v1/artifacts/{id}` answers `*/*` with a binary
  string, so a generated client reads bytes instead of failing on JSON;
  the TypeScript client was generated again.
- **A refusal while a body is read is `422` and names its member, its
  step and its item** (F115; api-06, api-07, jobs-08): a null or a number
  for an enumerated member (`robots`, `request_kind`, `wait.until`,
  `screenshot.format`) is no longer `400` "Failed to parse the request
  body as JSON"; `field` is the path as written (`items[1].timeout_ms`,
  `defaults.timeout_ms`, `webhook.url`, `actions[2].selector`), with
  `step` for a flow's step and `item` for a batch's item.
- **An operator's key reads and cancels any key's job, on the audit
  trail** (F117; auth-02, decided by the planner): a key with `admin`
  beside `jobs` reads and cancels another key's job as an operator's
  power, and each such read and every cancel, the owner's own included,
  writes an audit event (`job.show`, `job.items`, `job.cancel`) with the
  caller's key and the job's as `owner_key`. A key without `admin` still
  reads `404 job_not_found`. Spec §16.3 says so.
- **`/readyz` answers `503 stopping` for as long as the server stops**
  (F121; jobs-04, api-16): the listener stayed open only until the signal,
  so for the whole wind-down every request, a load balancer's included,
  met a reset connection. It now stays open while the pages that are
  being read are waited for and the requests with a key in flight end (at
  most `server.shutdown_grace` from the signal), and closes after.
- **The `method` label of the API's metrics is bounded** (F131;
  secrecy-04): a method HTTP defines, or `other`; a client without a key
  could add a series for every method it made up, 4 kB labels included.
- **Every nested configuration key can be set alone** (F132; cli-01):
  `KAGE__PERSONAS__WARMUP__VISITS__MIN=2`, or the same member alone in
  `kage.yaml`, was `missing field max` for twenty keys of that shape; the
  defaults are now the first layer of the configuration.
- **A password in a URL is refused or never shown, on every road**
  (F133; cli-03, cli-06, cli-08): `kage fetch` refuses a URL with
  credentials before anything is stored (it was kept in `requests`, the
  audit trail and the error line); the sidecars' URLs, a self-test page
  and a CORS origin refuse credentials at load without repeating them; a
  parameter of `database.url` the driver does not read is refused at load,
  naming the parameter and never its value, which the driver logged.
- **The API's small conformance items** (F134; api-09 to api-15,
  auth-01): an answer from the cache says `created_at` as a read of it
  later does; a path parameter that cannot be read (`%ff`) is `400
  invalid_request` as a problem; a head over `server.max_headers` or
  `server.max_header_bytes` is `431 headers_too_large` (a new code) as a
  problem with its request id, and a target over `server.max_uri_bytes`
  `414`, up to twice the limits, past which the HTTP layer answers alone
  (documented); a `Content-Length` over `server.max_body_bytes` is `413`
  on every endpoint, one that takes no body included; a member given twice
  is refused in a job as in a fetch; a `+json` media type is `415`; a
  `daily_page_budget` over 100 000 is `422`, not `500`, at the API and at
  `kage key create`.
- **The audit trail's gaps** (F135; auth-04, auth-06): a refusal at
  `/metrics` and `/docs` for a missing `admin` scope is on the trail
  (`admin.metrics.read`, `admin.docs.read`, `denied`), and a command of
  the CLI whose audit event cannot be written shows what it did and then
  ends non-zero, saying so.
- **What the loaders take and cannot mean is refused** (F136; auth-05,
  cli-12, extract-11, policy-06): a wildcard in
  `server.cors_allowed_origins` or in `egress.direct.private_names` (it
  matched nothing); a policy's `cache.max_ttl` or `cache.ttl` longer than
  the configuration's `cache.max_ttl`, at start, at a reload and in
  `kage config check`; and `GET /v1/policies/domains/{domain}` for a
  wildcard, an empty label or a label over 63 characters (`422`). The
  preview shows the cache lifetimes that hold.
- **The CLI and compose edges** (F137; cli-04, cli-05, cli-07, cli-09,
  cli-10, cli-11, cli-13): a list file named relative to `deploy/` without
  `./` (`KAGE_STATIC_LIST_FILE=list.txt`) is mounted as the documents say,
  where compose took it for the name of a volume and refused the project
  (the compose file mounts it in the long form); `scripts/dev-secrets.sh` no longer glues a
  new key onto a last line without its newline; `config check` refuses
  the values that made `serve` panic or run out of memory
  (`personas.retention_days`, `personas.archive_after`,
  `proxies.health.interval`, `database.max_connections`), and the archive
  sweep no longer panics on an overflowing date; `egress.direct.engines`
  outside `personas.mix` is refused; `kage fetch --output` is checked
  before a site is asked and the result is shown before the file is
  written; `--timeout` keeps the API's bounds; `null` from the
  environment switches an optional key off as in the file.
- **The items of a job show the result of an item that ended without its
  page** (F155), as `GET /v1/results/{id}` has since F109: `provider_error`
  with what ended it, where the list said `null`.
- **The doc comment of `GET /v1/results/{id}` says what is kept with a
  result** (F158): `pacing`, `behavior`, `console` and `side_effects` are
  stored with the result since F36 and read back, as spec §16.5 says; the
  comment that called them null was out of date.

- **A persona's display is its own X server's** (F80). Each engine's pool
  of display numbers knew only its own process: two pools on one host
  (two test workers, two sidecars sharing `/tmp`) gave out `:100` at the
  same moment, and the engine whose Xvfb lost either failed the start
  ("Xvfb exited with 1") or found the other's socket, called the display
  up and prepared the other's server; on a GitHub runner its `setxkbmap`
  there hung for its 10 s and the context failed `browser_launch_failed`.
  Measured locally, two such starts took the same number in 10 races of
  10. A display is now up only once Xvfb's lock names this engine's own
  server and the server answers a client, and a number another server
  holds is passed over for the next free one (20 races of 20 on two
  numbers, at most 123 ms). `setxkbmap` keeps its 10 s: under seven times
  more work than CPUs it took at most 165 ms.
- Two tests that read a slow runner as a failure: the carried fetch's
  test (`kage-api`) wanted its first page answered within the 300 ms wall
  time it sets for the second, and the test of a flow that waits for a
  site's one visitor (`kage-scheduler`, F188) measured the visit from the
  attempt's start, which comes after the moment the visit counts from.
- `tests/e2e/guard.sh` read its sites under the shipped `human` pacing, so
  a persona broke after a burst of 4 to 14 pages for a minute or more, and
  the Chromium persona's ninth page waited past the fetch's 180 s wall
  time and was answered 202. Its three sites are read at the pace of a
  test (`pacing: fast`), as the other scripts' sites are.
- **A certificate level 0 refuses, and a site's own `407` over `https`,
  are the site's answer** (F170; QA round two's tls-01, tls-03). wreq
  reports a refused handshake as a connection error, so a site whose
  certificate the plain client refused (expired, the wrong name, an
  authority it does not trust) was `proxy_failed` ("cannot connect through
  the proxy"): the proxy was blamed and probed, the site was asked again
  with every retry, and a `robots.txt` behind it was unavailable for a
  minute instead of an hour. kage-http now tells a TLS answer from a
  failed connection by the TLS library's own error: `connection_failed`
  with a server error's courtesy, and the self-test says the handshake
  failed. The forwarder notes every tunnel it opens, and an attempt the
  client named a failed proxy whose own tunnel was open is the site's:
  Firefox's proxy error for a site's `407` inside TLS is
  `navigation_failed`, as Chrome names the same page (spec §9, §14).
- **A `robots.txt` with a NUL byte, or saved as UTF-16, is read and kept
  once** (F171; QA round two's http-01). Its text went to Postgres as it
  came, which refused the NUL, so every level 0 fetch of the origin was
  `500 internal` and asked the site for the file again, and a level 2
  fetch `robots_unavailable`. The file is now read as UTF-8 or in the
  encoding its byte order mark names, with a NUL left out, so a file saved
  as UTF-16 with or without its mark reads as the site wrote it (spec §14).
- **Level 0 reads a page's encoding as the browsers do** (F172, F160; QA
  round two's http-06, http-05). A `<meta charset>` written inside an
  inline script was taken for the page's, so a windows-1252 page read as
  UTF-8, with replacement characters in its text and links no page names;
  a `<meta>` past the first 1024 bytes of a long head was not seen; an
  undeclared page in Shift_JIS, GBK, EUC-KR or another legacy encoding was
  read as windows-1252, and an undeclared UTF-8 page as UTF-8 where both
  browsers show mojibake. The scan for a `<meta>` now reads the markup as
  Chrome's does, token by token (scripts, styles, titles, comments are
  text), and on while the head lasts; an undeclared page goes to
  Firefox's own detector (chardetng 1.0.0, pinned), never allowed to
  answer UTF-8, with the site's top-level domain as its hint (spec §9).
- **A sitemap in a declared legacy encoding names the addresses it names**
  (F172; QA round two's http-04). The sitemap reader took every file for
  UTF-8, so `/caf\xE9` in an ISO-8859-1 file became `/caf%EF%BF%BD`; it
  now reads the file in the encoding of its byte order mark, its
  `Content-Type` or its XML declaration, else UTF-8 (spec §9, §13).
- **A link's query is written in its page's encoding, and the subresource
  emulation reads the page it fetched as decoded** (F161). At level 0 a
  link `?q=für` on a windows-1252 page asked for `?q=f%C3%BCr` where a
  browser asks for `?q=f%FCr`; the query is now encoded in the document's
  encoding as the URL standard has it, by the crawl's links, the
  extraction's and the assets of level 1, and the assets are read from the
  decoded page instead of its bytes as UTF-8 (spec §9).
- **Level 1's subresource emulation resolves an asset's name before it
  asks for it under `security.resolve_on_host`** (F148), as the page's own
  redirect hops are since F98: an asset whose name points into a denied
  range is refused and never asked for (spec §9, §19).

- **A robots.txt rule matches a path written with escaped unreserved
  characters** (F179; QA round two's http-03). Rules were compared with
  percent-escapes as written, as Google's matcher does, so under
  `robots: enforce` `/%70rivate` was read although `Disallow: /private`
  refuses it, and a rule written `/%62az` did not protect `/baz`. An escape
  of an unreserved character (a letter, a digit, `-`, `.`, `_`, `~`) is
  now that character in the rule and in the address, as RFC 9309 §2.2.2
  says; an escape of anything else (`%2F`) stays one (spec §14).

### Added

- **An operator trust anchor for the http path: `http.ca_file`** (F191). A
  PEM file of certificate authorities, none by default, that the persona's
  http clients, the plain client of level 0 and the proxy provider's API
  client trust besides the public ones, so that level 0 reaches a site
  under a private authority. It is for an authority of the operator's own,
  never a public one's root someone else holds the key of
  (`docs/runbooks/levels-and-egress.md`). `kage config check` and the
  server's start refuse a file that cannot be read or holds no
  certificate. QA round two's TLS world tests level 0 over `https` with it
  (`tests/qa/infra/tls/level0.sh`).

## [2.0.2] - 2026-11-04

### Added

- **The field campaign's runner** (`tests/field/`, `just field <index>`):
  drives one site's batch of a day through the API of a running stack and
  records it from the store, for a round a session runs on the owner's
  typed approval of the list (`docs/runbooks/field-campaign.md`, "A
  session runs it"). It deals each country's sites to its personas by a
  seeded draw, writes the round's policy entries into a private
  directory, pins every batch to the site's persona through a session (so
  a block is never retried by another persona and no persona reads two
  sites), runs one crawl at level 3 with a deny list for sign-in, account,
  basket, checkout and search pages, cancels it at a block that cools the
  persona past the day, at the end of the site's window or at a stop of
  the pool or the bandwidth, and writes a private record and an
  anonymised section that is refused when it would name a site, an
  address, an id or a token. Its library is tested with node's runner in
  `just test-scripts`; `tests/e2e/field.sh` runs it against the fixture
  site in `just test-e2e`. `tests/field/compose.field.yaml` is the
  campaign stack's overlay: the private policies, no automatic
  replacement, `Claude-User` among `robots.agents`, and the warm-up
  without Wikipedia's `Special:Random`.
- **The field campaign's first report**, `docs/field-reports/2026-10-29.md`:
  twenty sites read at level 3 by one persona each, the vendor found, the
  outcome rates per site, engine and pacing, the consent dialogs against
  the reader's clicks, the warm-up, and what the data says of the plan's
  open items. It names no site.
- **The `patient` pacing profile** in `policies/pacing-profiles.yaml`:
  about twice `human`'s gaps and rests, shorter bursts, longer breaks, one
  visitor at a time; a profile to choose, not the default.
- **`akamai-reference-error`**, a block signature for a denial the Akamai
  edge serves under a site's own branding, known by its
  `x-reference-error` header, with a synthetic fixture.

### Fixed

- **The scheduler keeps a site to its seats, waits out an outage of the
  pool, blames a dead proxy on the proxy, and a cancel reaches what waits
  (F106 to F109).** QA round one found four ways the scheduler and the
  job worker broke their own rules. Synchronous fetches that waited
  together recruited every persona of the pool in turn, past
  `domain_concurrency` and long before `visitor_wait` (sched-01): a
  synchronous request now goes past the seats only for a visitor's break
  that does not end within `visitor_wait`, and waits for a visitor in its
  gap however many wait. A batch sent while every proxy was in backoff
  failed its items with `no_persona` within two seconds (sched-04): work
  that a persona could take once one is ready is refused `no_persona`
  with `retry_at` a minute on, so a job is `paused` and resumes when the
  proxies return. A dead proxy was the site's server error: a browser
  reports a plain `http://` page whose proxy is down as
  `navigation_failed`, and the site was paused 30 s doubling for everyone
  (sched-05); the forwarder now notes, by caller and target, each
  connection whose proxy could not be reached, did not answer or refused
  its credential, an attempt that got no answer for its own page meanwhile
  is `proxy_failed` and counts nothing against the site (a proxy's `502`
  for an unreachable target, and a third party's host, still do), the
  persona leaves its visit and for five minutes is set aside for one that
  could start before then, and its proxy is probed at once. A
  cancel did not reach a fetch carried on as a job, nor a job queued
  behind `jobs.max_running`, and the request of an item that ended
  without its page answered `202 running` for ever (sched-07, jobs-07,
  jobs-03, auth-03): the carried fetch is taken out of the queue at once,
  a cancelled job nobody works is claimed past the limit and ended, every
  item that ends without its page ends its request, and
  `GET /v1/results/{id}` answers `200` with what ended a request whose
  job ended without it.

- **Level 0 reads robots.txt and sitemaps, decodes a page as a browser
  does, and a host has one name** (F99, F100, F104; QA round one's api-01,
  crawl-02, crawl-03, ssrf-05, extract-03, crawl-04, policy-01, ssrf-04).
  A `robots.txt` first asked for at level 0 was kept empty for a day, so
  `robots: enforce` let every page of the origin through at every level,
  and a level 0 crawl read no sitemap (`sitemap_unreadable`): the scout's
  answer and the crawl's sitemap reader looked only at a browser's page,
  and the plain client's body was dropped. Both now read the body the site
  sent at every level (`AttemptOutput::sent_body`), and the plain client
  keeps an enforced file's `Crawl-delay` between two pages of the host as
  a persona does. The http path read every body as UTF-8, so a page in
  ISO-8859-1 or Shift_JIS came back as replacement characters with
  `outcome: ok`, and a crawl asked for addresses no page names: it now
  reads a body in the encoding a browser takes for it, by the Encoding
  Standard (its byte order mark, the `charset` of `Content-Type`, its
  `<meta>` by the HTML standard's prescan, then UTF-8 or windows-1252;
  `kage_http::charset`, with `encoding_rs` 0.8.42, already in the
  lockfile, as a direct dependency), for the classifier, the extraction,
  a crawl's links and text, and `raw_body`, which is now that text where
  it was null. A host with one trailing dot was another site to the
  breaker, the cooldowns, the pace and the plain exit, and one with two
  (`http://localhost../`, `http://127.0.0.1../`) passed the SSRF guard on
  every road: `kage_core::urlnorm::normal_host` is the host's one normal
  form, one dot dropped where a request arrives and in every key, and the
  guard refuses a name with an empty label. The empty `robots_cache` rows
  a deployment that ran 2.0.1 with `enforce` and level 0 may still hold
  are cleared by the upgrade (below).

- **The upgrade clears the empty `robots.txt` files 2.0.1 kept (F99).**
  Migration `0019_robots_cache_empty_files` deletes, once, every
  `robots_cache` row of the shape the bug wrote (a `2xx` status, an empty
  body, not unreachable), so the site's scout asks for the file again when
  a request needs it; a real file, a `404` and an unreachable answer stay.
  An operator no longer clears the table by hand or waits a day.

- **Flows meet every site's policy, one `ssrf_denied` for a refused
  target, a page cannot stop a sidecar, and the self-test of a proxy reads
  its pages (F101, F102, F103, F105).** QA round one found four promises
  of the browser path broken. Every `goto` of a flow now meets the policy
  of its own site as a fetch of that address would: its `min_level` at
  acceptance, its enforced `robots.txt`, its breaker, pacing and hours and
  the persona's state there; a `human: false` step is judged by the site of
  its page, a wall a flow meets at a later site is booked to that site, and
  a later site's breaker trial ends with the flow (spec §10.5). A page that
  moves itself, is redirected, or is left by a flow's click or way back for
  a denied address or scheme, in either engine, and a name `egress.mode: direct`
  refuses for its address, at every level, end `ssrf_denied`, never retried
  and nothing kept, instead of `ok` on Chrome's error page or a retried
  `provider_error` (spec §19). Every read of a page is bounded (a page
  that stops answering ends as a `timeout` of its own, never as an empty
  page that cools the persona, and a screenshot or PDF the page never
  paints leaves no artifact and the same typed error), the sidecar's
  server bounds a navigation and a flow within Kage's own wait and fails
  its health check while one does not end, and a watchdog ends a sidecar whose event
  loop stopped answering (`SIDECAR_STALL_MS`, 30 s) so that compose starts
  it again: a page whose depth crashes Chrome's renderer and wedged the
  Chromium sidecar for good now costs one restart (spec §10.6; the cure of
  the crash is F146's). `kage selftest browser --proxy` hands its browser
  a forwarder of the command's own, so it reads its pages on the shipped
  compose and the provider's credentials never leave kage, and a run that
  read none of its pages says `inconclusive` and exits non-zero (spec
  §7.4, §7.5). A flow's later sites are named in the host's normal form
  as a request's is (F104): `pay.example.` is the site `pay.example`, its
  breaker, file and walls included.

- **`KageWebhookFailing`, `KageBlockRateAboveThreshold` and
  `KagePoolUnavailable` fire on what they are for.** QA round one found the
  first two one event late and the third never: a Prometheus counter is
  born with its first sample, which `increase()` never counts, so the
  first webhook failure and the first block of a domain were lost to the
  alerts and to every panel that counts events (secrecy-01); and every
  expiry of a proxy's backoff showed that proxy `degraded` for a scrape,
  which broke the pool alert's condition and started its ten minutes
  again, so that it never fired in eighteen minutes with every proxy down
  (secrecy-02). Every counter whose label values are known before any
  event now exists at zero from the start of the process (webhook
  deliveries, jobs and items, the crawl's pages, skips and duplicates, the
  API's and the scheduler's refusals, bandwidth, cache, `robots.txt`,
  replacements), so its first event is a change; the block-rate alert and
  the block panels read `kage_attempts_total`, whose domain arrives with
  the event, against its value an hour earlier, so the first block counts
  and a restart counts as zero. `kage_proxy_state` counts a proxy whose
  backoff ran out as `backoff` until a probe passes, and is set at every
  change of state, not only at the pool's maintenance pass. The rule tests
  start their series where the exposition starts, with the two findings
  as cases; the observability end-to-end test shows a first webhook failure
  firing its alert and the pool reading unavailable across a backoff's
  expiry (F110, F111).
- **A redirect hop of the http path at level 0 is resolved on the host
  under `security.resolve_on_host`, as the documents said it was.** The
  plain client of level 0 was built without the factory's resolver, so
  with the setting on a public page's 302 to a name that resolves into a
  private network was followed through the proxy and the hop's body
  returned to the caller, while the same name asked for directly was `422
  ssrf_denied` (QA round one, ssrf-01). Both clients of the http path now
  run one address check before every request they send: a hop with any
  address in a denied range, or with none, ends the fetch as `ssrf_denied`
  with nothing of the hop requested, returned or kept, and a name the host
  cannot look up counts as one with no address, as it does at acceptance
  (the persona's client gave such a hop an `http_client` failure before).
  The persona's client under `kage serve` already checked its hops. With
  the setting off nothing changes: the proxies resolve (F98).
- **A page nested thousands of elements deep no longer ends the process.**
  QA round one (finding extract-01) fetched a page of 5000 nested `<div>`
  with `include: ["extract"]`, and the kage process died of a stack
  overflow: every fetch, job claim and webhook delivery in flight with it,
  `/readyz` down until the container restarted, and the request without a
  result. A crawl at level 0 whose seed linked to such a page restarted the
  server three times and then said `succeeded`; a batch item said `ok` with
  `extract: null`. The walk that reads a page's links and its text for a
  crawl and for `links` of an extraction called itself once per level of
  nesting, so a page chose how deep the worker's 2 MiB stack was used. It
  is a loop over the tree now, with a stack of its own, like the parser
  and every other walk, measurement and rendering of the extractor
  already were; nothing on a page's path calls itself per level, and the
  worker's stack is unchanged. The result is whole at any depth: the
  finding's page gives its title, its hundred words and its links. Tests at
  each layer read pages of 5000 and 20 000 nested elements on a thread
  with a worker's stack, and the fixture site serves a page whose script
  nests ten thousand elements, which the end-to-end test reads through
  Firefox at level 2, as the finding did (F97). Chromium's sidecar does not
  answer the navigation of such a page in time, even at 2000 elements, and
  the fetch ends `sidecar_error`: a finding of its own, not fixed here.
- **A persona's tab holds no page of another request (F96, QA finding
  jobs-01).** A flow's `back` walked into the page the request before had
  left in the persona's tab, another key's as much as the same key's, and
  both engines reported the step `ok: true`; on a persona's first flow
  Chromium went back to `about:blank` with `ok: true`. Every navigation,
  flow and self-test now starts in a fresh tab of the persona's window,
  which holds no page, no history and no session storage of what came
  before (cookies and local storage are the profile's and stay, D6), and
  a way back never lands on the blank page a tab begins with or on the
  browser's error page: `back` at a flow's start fails as §10.5 says, on
  both engines, on the first request and on every later one, and a step
  that reads the tab before the flow's own first navigation reads a blank
  one. Only a crawl's pages share a tab, which Kage names with the crawl's
  job (contract 1.7.0, `NavigateRequest.tab`): its next page is still a
  click on the page before (§13, F28). No API consumer can name a tab.
- **The browser self-test loads a detection page once more when its
  navigation failed.** The first nightly live run (2026-10-30) lost its
  verdict on one page: the Firefox self-test through the second of its two
  proxies got `page.goto: Timeout 45000ms exceeded` on bot.sannysoft.com,
  the page counted as `unreachable`, and the live check refused a verdict
  that would rest on fewer checks, while the other three self-tests of the
  run scored 100 of 100. The sidecar now loads a page whose navigation
  ended in a timeout, a proxy or a network error a second time after a
  fixed pause of five seconds, through the same context, proxy and
  persona, and judges it by that load; a page that fails twice stays
  `unreachable` as before, and a page that arrived is never loaded again,
  whatever its checks say. The page report says how many loads a page took
  (`attempts`, contract 1.6.0, additive), the stored run and the persona's
  self-test event carry it (`retried`), `kage selftest browser` and `kage
  persona selftest` print it, and the live check prints the attempt a page
  was loaded on; its rule that a verdict rests on all checks is unchanged.
  Kage waits for a self-test as long as its pages may take with their
  second loads, not as long as every sidecar call may. The runbooks say
  that a detection page may see an address twice in one run (F95).
- **A page whose head outgrows a mebibyte is no longer judged blank.** The
  block signatures read only the first `settings.max_body_bytes` of a
  captured document (1 MiB); a page whose scripts grow its head past that
  before the visit ends left the classifier nothing but head to read, and
  the `soft-blank-page` rule judged a page full of text a soft block (seen
  in the field campaign). The shipped `policies/block-signatures.yaml`
  reads 16 MiB, more than a sidecar captures. A rule that counts text on a
  cut body abstaining is follow-up F88.
- The README's CI badge said failing while every gate passed. The
  report-only `mutants` job ran into its 30-minute timeout on every run; a
  job stopped by its timeout is cancelled even with `continue-on-error`,
  so every run on `main` ended cancelled, which the badge shows as
  failing. The job now stops its own run after 26 minutes and ends green,
  with the same artifact (`docs/runbooks/repo.md`, the jobs table).

### Changed

- `docs/runbooks/field-campaign.md`: a session the owner starts may run a
  round on the owner's typed approval of the list; a committed report
  names a site only as "Site N: <country> <category>, <vendor>".
- The end-to-end world (`deploy/compose.e2e.yaml`) answers to a second
  registrable name, `wall.field.test`, for the field runner's test.
- The workspace's `authors` and the OpenAPI document's contact name the
  maintainer, `serpe-nt`; `SECURITY.md` promises an answer within two
  weeks (it said one) and names its second section "What is not in
  scope".
- `.github/allowed_signers` names the tagger by the maintainer's GitHub
  noreply address, the address every commit and tag is made under from
  now on; the tags up to v2.0.1 verify against the list at their own
  commit (`docs/runbooks/repo.md`, Releases).

### Security

- `fast-uri` 3.1.9 and 4.2.3 in the sidecar and 3.1.9 in the API test
  client, by overrides, for four advisories: GHSA-w74x-v6f9-j3xg and
  GHSA-wjr9-j795-jxcr (moderate), GHSA-333x-w4r6-6crp and
  GHSA-xhq7-xmqj-769h (low). 2.0.0 and 2.0.1 ship 3.1.8 and 4.2.1 in the
  sidecar, and their changelogs do not name them. There `fast-uri` is the
  URI resolver of the schema compilers under fastify: it resolves the
  `$id` and `$ref` of the sidecar's own schemas, never a URL a caller
  sends or a page holds. The API client is test tooling and is in no image.
- `minimatch` 11.0.1 and `glob` 14.0.2 in the sidecar, by overrides, for
  GHSA-g3hv-75wg-m249 (moderate: a pattern an attacker supplies makes the
  matcher's preprocessing grow and its second pass quadratic, at
  optimization level 2) and GHSA-3g3m-2fjr-6pw4 (moderate: a walk of glob
  that was aborted kept reading directories after it had rejected). 2.0.0
  and 2.0.1 ship 10.2.6 and 13.0.6. Neither is on a request's path:
  minimatch is the file matcher of eslint and typescript-eslint, in no
  image, and glob is a dependency camoufox-js declares and its shipped
  code never imports, so the Firefox image carries the package and
  nothing loads it. The API test client
  keeps `minimatch` 5.1.9 under `@redocly/openapi-core` 1.34.20, which
  pins it and requires the module as a function, a shape minimatch 9 and
  later do not export, so its alert stays open: the one call is Redocly's
  header matching for a `$ref` fetched over HTTP, which the client never
  does, at the default optimization level, where the advisory's path is
  not reached.
- `utoipa-swagger-ui` 10.0.2 and `zip` 9.1.3, for five advisories against
  `zip` 8.6.0: GHSA-m665-v7pm-7grj (critical), GHSA-9hj8-73fh-9963,
  GHSA-hjqx-j4rw-g7xv and GHSA-q7v9-x93c-xqv3 (high), GHSA-8hxf-qr8p-62x4
  (moderate). `zip` never touched user data: it is a build dependency, and
  its one use is the build script of `utoipa-swagger-ui` unpacking the
  vendored Swagger UI bundle, checksummed in `Cargo.lock`, at compile time.
  It is not in the binary. The accepted exception for RUSTSEC-2026-0367,
  -0368 and -0369 is gone with it, and the Swagger UI bundle is unchanged.

## [2.0.1] - 2026-10-29

### Security

- `zstd` 0.14.3 and `zstd-safe` 8.2.0 under the response decoders of the
  HTTP path (level 0, and the proxy probes), which read what a site sends.
  In 2.0.0 and every 1.x, a site that answered with a corrupt legacy zstd
  frame could make a decoded body carry up to 32 KiB of stale memory of the
  Kage process (RUSTSEC-2026-0403: the decoders stream through the affected
  API, and legacy frames are compiled in); RUSTSEC-2026-0391 and -0398 are
  about APIs the decoders do not use. `zstd-sys` 2.1.2 (RUSTSEC-2026-0410,
  WebAssembly only). The older `zstd` 0.13.3 that `wreq-util` 0.2.0 uses to
  decompress TLS certificates has no fixed release; it makes a fresh read
  decoder for each certificate, which none of the three affects, and the
  advisories are accepted for it until 2026-12-31 or a `wreq-util` on
  `zstd` 0.14 (`docs/security-review.md`).

## [2.0.0] - 2026-10-27

Camouflage levels and egress (spec §25, ADR 0012, decision D50), a
provider-agnostic pool with declared lists (spec §7.1, ADR 0013, decision
D51), and the public face of decision D52. **Drain the job queues before
upgrading**, and **give every entry of a static list its country** (below):
an item of 1.x still queued names no level and fails at take-up with
`level_required`; nothing is decided for the caller.
`docs/runbooks/levels-and-egress.md`, "Upgrading from 1.x", is the whole
upgrade.

### Breaking

- **Every request names `level`**, 0 to 3, and a request without one is
  refused with `422 level_required`: `POST /v1/fetch`, every item of a
  batch (its own or `defaults.level`), a crawl's `defaults.level`, a
  flow's `level` (2 or 3), and `kage fetch --level`. There is no default.
  0 is a plain HTTP client that says it is Kage (`User-Agent:
  kage/<version>` unless the request names one), with no persona; 1 a
  persona's http client (what `render: http` was; refused with
  `level_unavailable` while no browser version of the installation has a
  verified profile, which is the case for the shipped Chrome 155 and
  Camoufox 156); 2 a persona's browser that loads the page, sends no input
  and leaves; 3 a persona's browser as a person (what 1.x did in a
  browser). Below 3 Kage is not pretending to be a person.
- **`render` is gone**: from requests (an unknown field now), from `kage
  fetch` (`--render` is refused; `--level` is required), from the domain
  policy file (a file that still has `render`, including the 1.x default
  `render: auto`, is refused with a message that names `min_level`: remove
  the key), from the cache key, and from the labels of
  `kage_requests_total`, `kage_attempts_total` and
  `kage_attempt_duration_seconds`, which carry `level` (`"0"` to `"3"`).
  The shipped dashboards and alert tests follow, and the block-rate alert
  counts levels 1 to 3 only: a block at level 0 is no breaker's.
- **Nothing escalates.** A block on the http path is never retried in a
  browser: the level is the request's ceiling. Results no longer have
  `escalated`; a block signature with `escalate` is refused.
- **Error codes renamed**: `render_needs_http` → `level_needs_http`,
  `render_kind_conflict` → `level_kind_conflict`, `render_include_conflict`
  → `level_include_conflict`. New: `level_required`, `level_below_policy`
  (a site's `min_level`), `level_unavailable`, `session_needs_persona` (a
  session at level 0).
- The response cache's key is at version 2 (the level replaces the
  render): no entry of 1.x is served after the upgrade.
- An attempt's `persona` and `engine` are null at level 0, which says its
  `exit` (`host` or `pool`) instead; `attempts.persona_id` and
  `attempts.engine` became nullable in the store (migration 0017).
- The policy preview says `min_level` in place of `first_render`.
- **A static list's country is a declaration** (ADR 0013): the persona of
  an entry follows the country, locale and zone the entry declares, and a
  geo lookup only verifies them (`proxy_geo_mismatch` after two that
  disagree, the persona's identity kept). In 1.x the lookup's country won.
  At the first 2.0 start a persona whose lookup had placed it in another
  country or language than its entry declares is made again
  (`declaration_changed`), and **an entry without a country loses its
  persona** (`undeclared`) and serves as a plain exit for level 0 only.
  Add a country to every entry that should carry a persona.
- A declared country the browser tables do not know (they know AT, BE,
  CA, CH, DE, ES, FR, GB, IE, IT, LU, NL, PL, PT, RO, SE, US) is refused at
  load unless the entry also declares a locale in a language they know;
  1.x gave such a persona `en-US, en`. The same rule holds for
  `egress.direct.country`.
- **The probes of a static list read the public echo**
  `https://checkip.amazonaws.com/` and the host's own address
  `https://api.ipify.org/`, where 1.x read Webshare's echo whatever the
  vendor; `proxies.health.echo_url` and `host_ip_url` are unset by default
  and resolve by provider (Webshare's own echo for Webshare). Set them to
  keep 1.x's endpoints, or to your own echo.
- Entries of a static list that share a host and port (a gateway's
  sessions) need an `id` each; their default ids collide and the list is
  refused.
- The `ProxyProvider` trait has `capabilities()`, and `replace`,
  `replace_status`, `replaced`, `account` and `stats` answer
  `Unsupported` by default; the static list now answers `Unsupported` for
  all of them (in 1.x it returned an empty log, an account and no stats).

### Added

- `level` on every result, and the still visit of level 2: the dwell is
  the site policy's `min_dwell` drawn upward (median one and a half times,
  95 % under three times), with no scrolling, no wandering pointer and no
  patience. Sidecar contract 1.5.0 (additive): `behavior.mode` (`human`,
  `still`) and a flow's `pace.wander`.
- Level 0, the plain client: wreq with its own TLS and HTTP/2, a minimal
  header set in a fixed order (recorded as
  `tests/fixtures/fingerprints/plain.json` and compared in the gate), the
  caller's headers and body as given (`Cookie` and `Authorization` too:
  sent to the request's origin only, never stored or logged), cookies a
  redirect chain sets kept for that chain only. It waits for the site's
  own limits (concurrency, requests per minute, the breaker's pause, the
  pause after server errors) and nothing of a persona's; a block is the
  answer at once and cools nobody. Under the pool it leaves through the
  site's scout's address and no other (`plain_exit_unavailable` while that
  proxy cannot carry traffic).
- `min_level` in the domain policy (0 by default); the shipped file sets 3
  for the detection pages (`bot.sannysoft.com`,
  `abrahamjuliot.github.io`, `browserscan.net`, `pixelscan.net`,
  `browserleaks.com`, `fingerprint.com`, `demo.fingerprint.com`).
- `egress.mode: direct`: Kage fetches from the host's own connection, with
  host personas (`egress.direct.personas`, 1 to 4) placed by the host's own
  geo lookup or by `egress.direct.country` and `egress.direct.locale`, on
  the engines `egress.direct.engines` names; the forwarder resolves and
  checks every target itself (`egress.direct.private_names` for names the
  operator allows to be private). Nothing leaves through the pool then,
  and under `egress.mode: proxies` nothing leaves from the host's address:
  `kage config check` and the start refuse both crossings, and the check
  reports `egress` with its warnings. `egress.plain_user_agent` sets the
  plain client's name.
- The bandwidth is counted by exit (`kage_bandwidth_bytes_total{egress}`,
  `bandwidth_usage.egress`); only the pool's counts against the
  provider's budget. `kage_jobs_accepted_total` and `kage_job_items_total`
  carry `level`.
- **Declared lists** (ADR 0013, M15): an entry declares `country`, and may
  declare `locale` (BCP 47, overriding the country's language) and
  `timezone` (IANA), with `city` informational; the YAML form also takes a
  proxy as `url: http://user:pass@host:port`, and the line form a sixth
  field, `host:port:username:password[:country[:locale]]`. A list given as
  `KAGE__PROXIES__STATIC_LIST_FILE` is read again at every sync; an edit
  that does not parse keeps the last good list (`static_list_invalid`). A
  corrected country or language makes a new persona; a corrected zone moves
  the one there is. `egress.direct.timezone` declares the host personas'
  zone by the same rule.
- **Plain exits**: a declared entry without a country carries no persona
  and is level 0's preferred exit under the pool, one per site, kept
  (`site_exits`, migration 0018; the declared `locale` and `timezone` on
  `proxies` too).
- **Provider capabilities**: `kage proxy list`, `kage proxy health`,
  `GET /v1/admin/pool` (`provider`) and `kage config check` say what the
  provider does not offer; a proxy due for a replacement its provider
  cannot make stays in backoff with one `replacement_unsupported` event.
  The admin proxy view and `kage proxy list --json` show `locale`,
  `timezone`, `declared`, `carries_persona` and `plain_exit`.
- **The provider conformance suite**
  (`crates/kage-proxy/tests/provider_conformance.rs`) and the provider
  guide in `CONTRIBUTING.md`.
- `kage proxy health` ends with how many proxies are live and how many
  dead (`4 checked: 3 live, 1 dead`; `live` and `dead` in its JSON), then
  the pool's line on a line of its own (`pool: …`). `kage config check` reports the
  health endpoints in force, the list's plain exits, and the
  `proxies.health` keys unused under `egress.mode: direct`.
- A proxy whose probe sees an older proxy's exit address carries nothing
  until it leaves by its own (`proxy_exit_shared`).
- The probe reads Kage's own echo (`kage echo serve`, its `peer`) and an
  address written with its port, so the operator's echo can be
  `proxies.health.echo_url`.
- **The public face** (decision D52): the README rewritten for 2.0 (what
  Kage is, who it is for, responsible use for the levels, the quick start,
  the levels and the egress modes in plain words, the three ways to run
  the pool, what a result holds, what is measured and the honest limits);
  `SECURITY.md` (the private advisory form, the latest release line only,
  what is and is not in scope); `CODE_OF_CONDUCT.md` (the Contributor
  Covenant 2.1); issue forms for a bug, a feature and a proxy provider;
  a pull-request template that is the definition of done; `CODEOWNERS`
  naming the release's files and the public ones; `CONTRIBUTING.md` with
  every `just` target and the definition of done.
- **Badges from the repository's own data**: CI's `coverage-badge` job
  writes the Rust workspace's line coverage, as the gate counts it, to the
  `gh-pages` branch on every push to `main` (one file, one commit, with the
  job's own token and `contents: write` alone), which shields.io draws;
  `just lint-docs` holds the toolchain and licence badges to
  `rust-toolchain.toml` and `Cargo.toml`; `just test-scripts` runs the
  gate scripts' own tests (`docs/runbooks/repo.md`, "Badges").
- `deploy/compose.yaml` takes where requests leave from and a declared list
  from `deploy/.env`: `KAGE_EGRESS_MODE` (`proxies` or `direct`) and
  `KAGE_STATIC_LIST_FILE`, a file the `kage` service mounts read-only.
- `nightly-live.yaml` runs by hand the `suite` it is given (`load`, the
  default, needing no secret; `live`; `both`), so that a release's load
  test no longer starts the live job.
- `tests/live/host-persona.sh` (`KAGE_LIVE=1 KAGE_LIVE_HOST=1`, never in
  the nightly run): the host persona of each engine under
  `egress.mode: direct`, placed by the lookup of the machine's own address
  and judged on the two detection pages with the engines' baselines.

### Fixed

- The proxy pool wrote a proxy and the health event that records it in
  two transactions (a new proxy and `proxy_added`, a probe's state change
  and its `proxy_state_changed` and `proxy_geo_observed`, a retirement, a
  replacement requested or finished), so a reader in between saw the
  proxy or its new state without the event; a slow runner's CLI test read
  a `healthy` proxy and no `proxy_added` (F65). The row and its events are
  now one write.
- Under `egress.mode: direct` an operator's `kage proxy health` and the
  admin probe still probed the idle pool; both refuse now ("the pool is
  idle", F68).
- The hand found a link it had to scroll to while the page still glided
  from the wheel, and aimed where the link was, not where it came to rest:
  a page that glides for longer than the hand's pause after a flick (a
  slow or loaded host) moves the link from under the pointer, and after
  two tries the hand gives up and a crawl types the address it meant to
  click (seen once in four gate runs of M14, F66). After the wheel the
  hand now goes to an element only once the page rests, and a link it
  does not come to rest on is logged with the reason.
- A proxy that never answered a probe got a persona when its backoff
  ended, because `degraded` is usable: a generation spent and a profile
  made for an address nothing was ever seen through (F71). A persona is
  made only for a proxy that has answered at least once; the host's own
  rows, which are never probed, always count as answered.
- `kage selftest browser --language` refused a Firefox locale without a
  region with a line break and a run of spaces in the middle of its
  message (F75).
- The OpenAPI document had an attempt's `status`, `persona`, `engine`,
  `exit` and `reason` as optional, though every attempt carries them,
  null where they do not apply (level 0 has no persona, a persona's
  attempt no exit). They are required and nullable now, so a client
  generated from the document may rely on them (F69); only `seed`, which
  an admin key alone sees, may be absent.
- Under `egress.mode: direct`, `kage persona selftest` and `kage selftest
  browser --persona` refused every host persona: the command's own
  forwarder took the pool's routes, which carry no host row, so the
  browser's self-test could reach no page. A command's forwarder now takes
  the server's routes, and the direct end-to-end test runs the host
  persona's self-test through it.
- An empty `KAGE__…_FILE` variable was read as a file named by nothing and
  stopped the start; it now counts as not set, like an empty secret
  variable, which is how compose passes an optional one.
- Since 1.0.0 every warm-up visit was judged a soft block: the visit
  captured no document, and the classifier read the page it was served as
  an empty body (F85). Each visit was logged as a warning, cooled its
  persona for the warm-up site and counted toward that site's breaker,
  and its proxy got no credit for the traffic; the visit itself, and the
  persona's warm-up, still counted. A warm-up visit now captures the
  document for the classifier alone, as every page a browser reads, and
  is judged on it; nothing of it is stored or logged.

### Security

- `rustls-webpki` 0.103.16 (RUSTSEC-2026-0382: certificate verification
  could accept distrusted intermediates), `webpki-roots` and
  `webpki-root-certs` 1.0.10 (RUSTSEC-2026-0381 and -0383: the bundled roots
  trusted distrusted emSign intermediates). They decide which certificates
  Kage's own clients accept (the roots wreq and the self-test client trust,
  rustls' verification of the database's and the echo's); nothing a target
  sees moves, and the recorded fingerprints are unchanged.
- `ctutils` 0.4.4 (RUSTSEC-2026-0385: mask generation and `u128`
  comparisons that were to be constant-time could branch), under the
  hashes, HMACs and the AEAD that seal credentials and sign tokens and
  webhooks.
- `tokio` 1.53.3 (RUSTSEC-2026-0386: `AsyncFd::new` and its siblings are
  unsound). Kage calls none of them.
- The sidecar: `zod` 4.6.6 (GHSA-mrhx-c7xc-m3w5: validating an oversized
  constrained collection could exhaust memory; the contract document is
  unchanged) and `fastify` 5.12.6 (GHSA-389g-gv7q-r4x8: a header
  validation bypass through case-sensitive `propertyNames`).

## [1.0.2] - 2026-10-19

### Fixed

- **Every Chromium persona of 1.0.0 and 1.0.1 showed a page three things a
  stock Chrome 155 does not**, all from the driver's default switches
  (patchright's, Playwright's `chromiumSwitches`), measured against a
  Chrome nobody configured: a bar over the page on every start ("You are
  using an unsupported command-line flag:
  `--disable-blink-features=AutomationControlled`"), which made the
  viewport 56 px shorter than the window's; third-party storage not
  partitioned (a cross-site frame read its site's first-party
  `localStorage` and IndexedDB); and no HTTPS upgrade (an `http` address of
  a public host went to http directly, where Chrome asks it on 443 first
  and falls back by itself). The engine now names every switch Chrome is
  started with and leaves the rest to Chrome (ADR 0014): it keeps 12 of the
  driver's 25 for the driver, the hand or the container, leaves 13 out
  (`ThirdPartyStoragePartitioning`, `HttpsUpgrades`, `PaintHolding`,
  `Translate` and the other disabled features, the background throttling
  switches, `--force-color-profile=srgb` among them), and adds
  `--test-type`, which suppresses the bar and changed nothing a page reads.
  Each persona moves at its next context open. The wire is unchanged (the
  capture against the echo equals the committed one).
- The Chromium parity test of a paced flow failed on a slow host (0.6 of a
  CPU, as on GitHub's runners): the unpaced click came after the paced
  floor because the page drew its first frames 0.9 to 1.3 s after `load`,
  and the hand waits for them. The input recorder notes those frames, and
  the click is held to the floor from there.

### Changed

- Known tells kept on purpose and written down
  (`docs/runbooks/engine-chromium.md`, security review T5 to T7): the
  built-in AI APIs answer `unavailable` (`OptimizationHints` stays off, so
  a page cannot make a persona download a model through its proxy), Google's
  properties see no variations seed and no `X-Client-Data`
  (`--disable-background-networking` stays), Cast discovery stays off, and
  WebGL from llvmpipe is reached past Chrome's own blocklist. A result of a
  navigation that Chrome upgraded and that fell back to http shows Chrome's
  internal `307` from the https address as the one hop of its chain.
- The live browser check measures Chromium's idle traffic in two windows
  of its own, with Kage's switches and without
  `--disable-background-networking`, each with the bytes per persona-hour
  and the hosts asked for (about 89 kB and 139 kB, measured on
  2026-10-19), and the Chromium baseline
  (`tests/fixtures/selftest/chromium-155-live.json`) is recorded anew with
  the new switches: 100 of 100, every check as on 2026-10-09, CreepJS's
  "like headless" 38 % (44 % before).

## [1.0.1] - 2026-10-19

### Changed

- The Firefox engine runs Camoufox **156.0.1-beta.39** (Firefox 156.0.1),
  pinned by URL and checksum with its `omni.ja` by a second checksum, in
  place of 152.0.4-beta.30 and its Juggler backport (ADR 0011, which
  supersedes ADR 0010). It removes four things a page could read of every
  1.0.0 Firefox persona and of no stock Firefox: a page's
  `new Worker("chrome://juggler/…")` worked, a cross-site frame read the
  persona's first-party cookies and storage, `window.open()` without
  activation opened a window, and pages had 15 extra `set…` functions.
  Reading a page still grants it no user activation, now by the build
  itself. `engines.firefox.browser_major` is 156; Firefox 156 is
  browser-only on the http path (JA4
  `t13d1517h2_8daaf6152771_3cbfd9057e0d`, as a stock Firefox 156.0.1), and
  its capture replaces the 152 one. The Firefox image grows by about
  1.2 GB (the build bundles 2.1 GB of fonts).
- The launch plan speaks the persona's language at startup: its Firefox
  UI locale (`intl.locale.requested`, a table per country checked against
  the build's language packs) and the plan's other preferences reach the
  build through `CAMOU_PREFS` before the first page, so that `Intl` and the
  browser's own messages are the persona's (on 152 the messages were
  English). The engine leaves out of the configuration the keys the build
  declares `removed` and never applies `navigator.doNotTrack` or
  `navigator.globalPrivacyControl`, which the generator draws for nearly
  every device and 156 would have shown without the `Sec-GPC` header.
  WebGPU is on for Windows claims and for macOS claims with an Apple
  graphics card, and the memory cache and compression dictionaries are on,
  as in stock Firefox 156.

### Added

- `POST /v1/personas/upgrade` (sidecar contract 1.4.0, additive): a stored
  persona moved to the browser major its engine runs, the same bytes for
  the same document. At a persona's first open under a newer major the
  manager has it moved, stores it with its new `browser_major`,
  `user_agent` and `wreq_profile`, and records `persona_browser_upgraded`
  with what the persona was before; its sessions, cookies, http jar and
  per-domain state continue. Personas of 1.0.0 move to Firefox 156 this
  way, at their next open.
- Before a profile's first start under a newer Firefox major the engine
  copies it to `.upgrade/<persona id>/` on the personas volume; kage
  deletes a copy after `personas.upgrade_backup_days` (7). The rollback
  within that window is `docs/runbooks/upgrading-an-engine.md`, "Going
  back", and a test runs its database statement.
- Probe checks, hard for both engines: `coherence.intl_language` (the
  language of `Intl` against `navigator.language`),
  `headers.navigation.gpc` and `headers.navigation.dnt` (what a script
  reads against what the navigation sent), `automation.driver_worker` (a
  `chrome://juggler` worker) and `automation.extra_globals` (a `set…`
  function the browser does not have). The parity suite states what a
  page reads of a persona's document, of a moved persona, of third-party
  storage and of an unrequested popup, per engine. On Chromium the storage
  statement records a tell it found: a cross-site frame reads its site's
  first-party `localStorage`, because patchright's default switches turn
  third-party storage partitioning off (security review T2). Chrome is
  unchanged here; the audit of its launch switches is the next milestone.
- `scripts/audit-camoufox-prefs.mjs`: the preference audit of a Camoufox
  build against a stock Firefox of the same version, for the next bump;
  its table for 156 is `docs/evidence/camoufox-156-prefs-audit.tsv`.

### Removed

- `scripts/patch-camoufox-juggler.mjs`, its two checksums and the
  startup-cache clearing of the engine (ADR 0010). The `omni.sha256` notes
  in existing profiles are no longer read.

## [1.0.0] - 2026-10-18

The first release. Kage fetches web pages through a pool of static
residential proxies, one long-lived persona per address, in a real
browser (Chrome patched by patchright, or Camoufox, each in a hardened
sidecar) or on the http path with a browser's own TLS and HTTP/2
fingerprint; one page at a time or as batches, scripted flows and crawls,
with extraction, `robots.txt` per site, a response cache, webhooks,
sessions and an admin API, and with metrics, traces and an optional
observability stack. What follows is the record of the milestones M0 to
M12 that made it, newest first within each kind of change.

### Added

- The load test of the release (`tests/e2e/load.sh`, `tests/load/batch.js`):
  200 queued fetches, one batch job of three visitors, of the fixture site,
  driven by k6 from its pinned image with its usage report off. Under
  `fast` (design A, in `just test-e2e`) it must end in 45 to 240 s;
  under the test-only `load` profile, `human`'s shape at a fifth of its
  times at the shipped caps (design B, `just test-load`, before a release
  and in the nightly), in 540 to 720 s with the cap of 20 starts a minute
  reached and never exceeded. Both: every item `ok` with 200 at its first
  attempt in a browser and not from the cache, every page asked for once,
  by at most three addresses and without a forwarding header, no persona
  on two pages at once, the job never `paused`; B also at least 100 ms
  from the end of a page to the persona's next.
- M12, the follow-ups carried into the release:
  - `kage fetch` takes `--extract`, `--cache-ttl <duration>` and
    `--robots policy|report|enforce|ignore` and shows what they return:
    what the site's `robots.txt` says of the address, whether the answer
    came from the response cache and when its page was fetched, and the
    title, the words and the links of what was extracted (`robots`,
    `cached`, `cached_at`, `cache_ttl_s` and `extract` with `--json`).
    A wish the site's policy does not allow is refused before anything
    starts, as the API refuses it. The command line's cache entries are
    its own, and a fetch that may fill the cache keeps its document, so
    that `--output` writes the stored page for an answer from the cache
    (F50).
  - A test holds the bound on how much of a `robots.txt` is ever read
    (`MAX_ROBOTS_BYTES`, 4 MiB) to its value: the one mutant that
    survived on M11's lines of `kage-core` (F50).
  - A stored result keeps what its answer said of the visit besides the
    page: `pacing`, `behavior`, `console` and `side_effects` are the same
    in the answer of `POST /v1/fetch`, in `GET /v1/results/{id}` and in
    an item's result of a job, where they were null before (F36;
    migration 0016, `results.visit`). An answer from the response cache
    shows what the persona did on the page, the browser's log and what a
    capture fired as the visit that got the page had them, and its own
    pacing with `waited_ms: 0`. A result keeps at most the first 1000
    entries of a browser's log, each text cut at 4096 bytes.
  - A page of a crawl that changed hands between its stored result and
    its item keeps its links (F49). What the crawl takes from a page
    (where it ended, its links with whether a reader can see each, its
    text) is stored with the result (`results.reading`, migration 0016)
    and forgotten once the crawl has recorded the page; a worker that
    takes the job up reads on along those links instead of recording the
    page as read without any. The rule that turns a page into what the
    crawl takes moved into the pipeline, so that a page read now and one
    taken up later are read alike.
  - A server that stops finishes the pages that are being read (F39).
    Until now a fetch that was carried on as a job ran in a task nobody
    waited for, the job worker waited 20 s for pages that take one to two
    minutes, and Docker killed the container after 10 s: the attempt was
    cut without a record and the page fetched again after the restart,
    so the site saw it twice. Now the scheduler grants nothing more from
    the moment of the signal, the server waits for every attempt that is
    under way for at most `jobs.wind_down` (new, 150 s, at most 15 m),
    and what outlasts the wait is cut and written down as an attempt
    with the reason `interrupted`, which cools nobody and counts toward
    the request's retries. `kage` has a `stop_grace_period` of 200 s in
    `deploy/compose.yaml`. A request that waited for a persona when the
    signal came is answered `shutting_down` at once instead of waiting
    out the grace.
  - The `link` and `search_engine` entries that load a page to start
    from click as the entry from the open page does (F48). Their result
    said `ttfb_ms` 0 and counted the hand's way to the link into the
    times; a link over two lines was missed in Chrome (the hand aimed at
    the rectangle around both lines); a link under something else was
    clicked through it in Firefox; a link for another tab was clicked; a
    click answered by a page that draws itself waited 15 s; and a file
    the browser saved was `arrived` with the start page's document under
    the file's address. Now the times count from the click, only a link
    a reader can see that leads on in this tab is clicked, on the largest
    of its boxes and only when the pointer rests on it, a page that
    answers itself ends the wait after 1.5 s, and a file is no page
    (`aborted`). A client-routed site still costs a click and a typed
    load per page: documented in spec §10.4, not solved.
  - Traces (spec §20): every request is a trace, `api.request` →
    `pipeline.fetch` → `scheduler.wait` → `attempt` → `sidecar.navigate` or
    `sidecar.flow`, and every page of a job one from `job.item`; webhook
    attempts are `webhook.deliver`. With `telemetry.otlp_endpoint` set the
    spans go to that collector as OTLP over HTTP with protobuf, through
    wreq and never a proxy; without it nothing leaves the process. Every
    JSON log line written inside a span carries `trace_id` and `span_id`,
    and a request to a sidecar its `traceparent`. No span holds a URL's
    path or query, an address, a seed, a token or a fingerprint.
    `deny.toml` bans `reqwest`, which `opentelemetry-otlp` brings with its
    default features.
  - The sidecars' half of the traces: a navigation and a flow are spans of
    their own, the children of the span Kage names in the `traceparent` of
    its request, sent as OTLP over HTTP with protobuf when
    `SIDECAR_OTLP_ENDPOINT` is set (`SIDECAR_SERVICE_NAME`, default
    `kage-sidecar-<engine>`). The five `@opentelemetry/*` packages are
    loaded only then, and patch nothing. Every line of a request of Kage's
    carries its `trace_id`, and a line written during a navigation or a
    flow its `span_id`. `@opentelemetry/sdk-node`, planned since M0, is not
    used.
  - The `observability` profile (`deploy/compose.observability.yaml`): an
    OpenTelemetry Collector, Jaeger, Prometheus and Grafana at pinned
    digests, hardened like the rest of the stack, with Grafana alone
    published, on loopback. Seven dashboards (pool and personas, pacing
    and visits, blocks and breakers, jobs and crawls, webhooks, bandwidth
    against the plan's cap, cache and robots.txt), written by
    `scripts/grafana-dashboards.mjs`; seven alert rules (Kage down, no
    usable proxy, 80 % of the bandwidth budget, a breaker open, a domain's
    blocks at its policy's threshold, a persona retired, a webhook failing
    for good) with `promtool` tests. `just lint` checks the dashboards and
    the rules; `tests/e2e/observability.sh` reads one trace from the API
    to the browser back from Jaeger and greps every log line and span for
    the stack's secrets. Runbooks: `observability.md`, `block-report.md`,
    `field-campaign.md` (the owner's M13 campaign).
  - Two identical requests under way at the same moment are one visit
    (F52): of two fetches or batch items with one cache key in one
    process, the second waits for the first and is answered from the
    cache with what it stored; when the first kept nothing, the second
    makes its own visit. `kage_cache_requests_total{result="joined"}`
    counts the waits. The same crawl asked for again inside the lifetime
    still visits every page again.
  - A site's scout has an end to its rule and the operator a way to give
    a site another one (F51). A persona that read a site is kept from
    scouting it for `robots.scout_quarantine` (new, 30 days, 1 to 3650
    days), no longer for good, so a site whose every persona had read it
    once gets a scout again. Among the site's own personas the scout is
    first one whose engine keeps another reader of the site, so the
    preference for a Firefox no longer takes a site's only Firefox while
    a Chrome can ask. `POST /v1/admin/sites/{site}/scout` gives a site
    whose scout is not ready (and which, enforcing its file, is closed
    until the scout is back) another one, chosen by the same rule and
    never the one it had; the audit trail names the site, the new scout
    and the one before.
  - The pin of `hickory-resolver`, which no crate ever used, is gone
    (F37), and `just deny` now fails on a pin in
    `[workspace.dependencies]` that no crate of the workspace uses
    (`scripts/check-workspace-pins.mjs`; what is declared on purpose is
    listed there with its reason). The workspace entry of `html5ever`,
    which no crate of ours names, is gone too: it comes through `scraper`
    at 0.39.0, held by `Cargo.lock`.

- M11, extraction, `robots.txt` and the response cache:
  - `include: ["extract"]` returns what a page says: `title`,
    `description`, `canonical`, `lang`, `published_at`, `modified_at`,
    `meta`, `opengraph`, `twitter`, `jsonld`, `links`, `headings`, and
    its main content as `text` and `markdown` with `word_count` and
    `thin_content`. It is read from the document the visit captured,
    never by a second request, in a fetch, a batch's items, a flow's
    captures and a crawl's pages. `extract: { markdown, links }` leaves a
    part out.
  - The main content is Readability's rules (Firefox's reader view)
    ported onto the tree a crawl reads its links from, so a page is
    parsed once, with three rules of Kage's own (furniture is never
    content and no candidate means no content; bylines are metadata;
    siblings of the same shape are content). Mean F1 against text marked
    by hand: 97.0 on ten written pages of ten kinds, 97.7 on three more
    that were never tuned on; the furniture rule alone reaches 76.2, the
    best crate measured (`dom_smoothie`) 89.4. The markdown is written by
    the same walk as the text: fenced code with its language, GFM tables,
    absolute links, nested lists. Golden files per fixture page,
    regenerated by `just goldens`.
  - `robots.txt`. A reader never asks for the file, so asking marks the
    address that does: a site's file is asked for only where its policy
    says `report` or `enforce`, by the site's scout (one persona per
    site, which reads none of its pages and also asks for its sitemaps),
    once a day at most. Every result carries
    `robots: { fetched, allowed, matched_rule, crawl_delay }`. Under
    `enforce` what the file disallows is `robots_denied` and never asked
    for, a file that cannot be had closes the origin until it is asked
    for again, and `Crawl-delay` is a floor under each persona's gap on
    the host. A crawl never makes a disallowed address a page
    (`skipped.robots_denied`) and takes its sitemaps from the file.
    Parser and matcher are Kage's own, by Google's rules.
  - The response cache. `cache_ttl_s` (or the policy's `cache.ttl`): a
    request whose key holds a result that is young enough is answered
    with it, with `cached: true` and `cached_at`, without a visit and
    without a page of the daily budget. The key is everything that
    changes what a result holds, the include set and the API key among
    it; a policy may share a site's pages between keys (`cache.shared`).
    A crawl fills the cache and never reads it; a flow and a session stay
    out of it.
  - Configuration: `extract.thin_words`, `robots.ttl`,
    `robots.error_ttl`, `robots.max_bytes`, `robots.agents`,
    `cache.max_ttl`; the policy's `cache` section. Error codes
    `robots_enforced`, `robots_ignored`, `cache_ttl_too_long`. Metrics
    `kage_extract_duration_seconds`, `kage_robots_requests_total`,
    `kage_robots_denied_total`, `kage_cache_requests_total`. Migration
    0015.
  - The API test client reads what a result gained (`extractOf`,
    `cachedAt`, `robotsDenial`); `tests/e2e/extract.sh` runs all of the
    above by real personas of both engines and checks it against the
    fixture site's own request log: the essay asked for once per fetch
    and not at all while the cache answered, `robots.txt` asked for once
    by an address that read no page, the page it disallows never asked
    for, the sitemap it names read in place of the guess.

- M10, the crawler:
  - `POST /v1/jobs` takes `type: "crawl"` (the `crawl` scope besides
    `jobs`): `seeds`, `allow` and `deny` patterns on the normalized
    address, `max_depth`, `max_pages`, `same_site_only`, `use_sitemaps`,
    `defaults` for every page, `visitors`, `session_id` and `webhook`. A
    crawl is accepted whole or not at all, with `Idempotency-Key`, cancel,
    pause and deadline as a batch has them. It has no items when it is
    accepted: one is added for every page it asks for, with the page's
    depth, where its link was found, how it was reached and what it
    repeats, and the job shows how far the crawl has come and why it
    stopped reading.
  - A crawl reads like a reader, not breadth-first: the next page is a
    link in the text of the page that is open, else in the text of a page
    up to three entries back in the tab (a reader goes back to the
    listing for the next article), else a link of a menu within the same
    reach, and an address is typed only when the tab leads nowhere new. In a browser the persona clicks
    its way (sidecar contract 1.3.0: an entry by a link of a page it has
    been reading, with the keyboard's way back; F28); on the http path
    the page that holds the link is the `Referer`. Measured with the
    frontier itself (`cargo run -p kage-crawl --example reader_order`):
    breadth-first types 96 % of the addresses of a shop and 79 % of a
    blog's, this order 8 % and one address of 344; on the fixture's
    listing of ten articles it types 1 of 18 where taking the open page's
    menu first typed 11.
  - One persona reads one site (its registrable domain) through the
    scheduler like every other fetch: pacing, visits, waking hours,
    breaker and cooldowns are the same. `visitors` asks for more, up to
    the pacing's `domain_concurrency`.
  - Links no reader can see are never followed (`capture.links` of
    contract 1.3.0 says of every link whether it is rendered, has a box,
    is on the page and is not transparent; on the http path what the
    markup itself hides) and are counted as `hidden`.
  - Duplicates: one entry per normalized URL, the end of a redirect
    included; a page with the content hash of an earlier one is flagged
    and its links are not followed from there; a page whose 64-bit SimHash
    is at most 6 bits from an earlier one's is flagged as a near-duplicate
    and read on from. What is compared is the text without what the site
    repeats on every page.
  - Sitemaps are off by default: no reader asks for `/sitemap.xml`. With
    `use_sitemaps` a scout reads them first: a persona that is not the
    site's reader and never becomes it, a Firefox persona when one is free
    (Chrome saves a gzipped sitemap as a file). Where nobody but the
    reader could ask, nobody asks.
  - `kage-crawl`: the frontier (the reader's order, depth by the shortest
    way with lifting, the page cap, duplicates), the page reader (links
    with whether the markup hides them and whether they stand in the
    site's furniture, the main text), SimHash, sitemaps (index, gzip,
    `lastmod`), and the scope of a crawl. URL normalization in `kage-core`
    is property-tested, with twelve more tracking parameters.
  - A crawl section in the configuration (`crawl`), the frontier in
    `crawl_frontier` (migration 0014), a page claimed for its item with
    `SELECT ... FOR UPDATE SKIP LOCKED`, and a crawl that changes hands
    goes on where it stands. Metrics `kage_crawl_pages_total{reached}`,
    `kage_crawl_skipped_total{reason}` and
    `kage_crawl_duplicates_total{kind}`.
  - The TypeScript test client drives a crawl (`createCrawl`,
    `crawlProgress`, `readCrawlPages`); `tests/e2e/crawl.sh` reads the
    fixture site with real personas of both engines.
- A persona rests between leaving a page and asking for the next one of
  the same sitting (F43): `rest_ms` of a pacing profile (`human`: floor
  700 ms, median 2.2 s, p95 7 s; `fast`: none), applied by the planner.
  Before, a page that was read for longer than the gap was followed by the
  next one 1 to 3 ms after it was left, in both browsers.
- A fetch's `behavior` says the patience the persona had with the page
  (`patience_ms`), how far down it came (`scroll_reached`) and what ended
  its scrolling (`scroll_ended_by`: `depth`, `patience` or `page`); the
  patience is kept with the attempt (`attempts.patience_ms`).

- M9, jobs and webhooks:
  - `POST /v1/jobs` with `batch` and `flow` jobs, accepted whole or not at
    all, with `Idempotency-Key` for a day; `GET /v1/jobs/{id}`,
    `GET /v1/jobs/{id}/items` (paginated, each item with its result) and
    `POST /v1/jobs/{id}/cancel` (cooperative: the page under way is
    finished, nothing more is begun). A worker claims jobs with
    `SELECT ... FOR UPDATE SKIP LOCKED` under a lease, and a job whose
    worker stopped is taken up again where its items stand.
  - A batch has one visitor per site: one persona reads the site's pages
    in order and another takes over only when it cannot go on. `visitors`
    asks for more, up to the pacing's `domain_concurrency`. An item that
    cannot be attempted now waits instead of failing, and a job whose
    every remaining item waits is `paused` until the time the scheduler
    named, for at most `jobs.max_age`.
  - A flow is one browser attempt of one persona, always paced like a
    person (sidecar contract 1.2.0: a dwell on every page it arrives on, a
    thinking time before every action). Its steps are items, each capture
    a result of its own. Every `goto` passes the SSRF guard at acceptance
    and everything a flow visited is checked afterwards. `human: false`
    steps need the site policy's new `driver_input`.
  - Webhooks: `job.completed`, `job.failed` and `job.progress` as thin
    events signed with HMAC-SHA-256 over `<timestamp>.<body>`
    (`X-Kage-Signature`), to receivers the operator listed
    (`webhooks.allowed_origins`, none by default; `webhooks.private_origins`
    for those on the operator's own network), tried again five times on a
    jittered schedule, with a delivery log on the job.
  - A synchronous fetch that outlasts its wall time is carried on as a job
    of one item under its own request id (F35): the `202` has a `job_id`,
    and the result is reachable after a restart of the server.
  - `POST /v1/admin/purge` deletes what a key fetched before its retention
    ends, on the audit log (F33); finished jobs are deleted after
    `jobs.retention_days`.
  - Metrics for jobs, their items and webhook deliveries (spec §20).
  - `tests/e2e/jobs.sh`: a batch of 50 pages, a flow in each engine, a
    cancel, the webhook's signature at a receiver, a fetch carried across
    a restart, and the purge, on the compose stack; the TypeScript test
    client drives the jobs.

- M8, the public API v1 and the admin API:
  - `POST /v1/fetch` over the pipeline of M7: one page fetched while the
    caller waits, answered `200` with its result whatever the site did (a
    block is the result's `outcome`), and `202` with the request's id when
    it outlasts `scheduler.sync_wall_time`; `GET /v1/results/{id}` returns
    a result again and `GET /v1/artifacts/{id}` streams what was kept of a
    page (the document, the raw body, a screenshot, a PDF, the bodies of
    captured XHR responses).
  - OpenAPI 3.1 generated from the Rust types, served at `/openapi.json`,
    committed as `crates/kage-api/openapi.json`, printed by `kage openapi`,
    with Swagger UI at `/docs` for the admin scope. Errors are RFC 9457
    problem documents with a stable `code`; every answer has
    `X-Request-Id`.
  - API keys `kage_<keyid>_<secret>`: 32 random bytes of which only the
    SHA-256 is stored, five independent scopes, and per key requests per
    minute, requests in flight and a daily page budget, beside a limit of
    requests per minute for the whole API. `kage key create | list | revoke
    | rotate` and the same through `/v1/admin/keys`. Every admin call and
    every change at the command line is in `audit_events`.
  - What a request may ask of a persona's behaviour: `behavior.scroll_depth`
    (0 is no scrolling), `behavior.dwell_ms` (the median of what the
    persona draws from, never below the policy's new `min_dwell`) and
    `behavior.referer_strategy`; a policy's new `behavior_locked` ignores
    them. A `timeout_ms` too short for a visit is refused, not clamped.
    The result's `behavior` and `pacing` say what applied.
  - `request_kind: fetch | xhr` on the http path (follow-up F6): a request
    sent as a page's script sends one, with the header order, `Sec-Fetch-*`
    values, `Accept` and `Priority` Chrome 155 and Firefox 152 were
    captured sending, the page that makes it as `Referer`, and an `Origin`
    where a browser sends one. What a browser would preflight is refused.
  - Sessions through the API: opened by `POST /v1/sessions` and by nothing
    else, pinned to one persona that hints and a domain's policy choose,
    never moved; a fetch whose constraints exclude its session's persona
    is `409 session_persona_conflict` and nothing is fetched.
  - The admin endpoints: personas (list, show, retire, regenerate), proxies
    (list, probe, replace), the pool with the bandwidth budget, a policy
    reload, the audit trail. A persona's self-tests run in the server,
    through the scheduler's gate and the forwarder, in the browser context
    real work has open (follow-up F29).
  - What a consumer sees: a persona as a handle of the key's own, never a
    persona's id, a proxy, an address or a seed; the cookies a site set
    without their values (`security.expose_set_cookie` returns them).
  - The SSRF guard on every target, with `security.resolve_on_host` for a
    lookup on the Kage host (off by default: the proxy resolves), and a
    guard for the webhook URLs of M9.
  - A listener with the limits `axum::serve` has no switch for: the size
    and count of headers, a deadline for the head of a request (slowloris),
    a deadline for its body, a connection cap, a graceful stop; body and
    request-target limits; CORS off unless origins are named.
  - `/metrics`: the Prometheus exporter over the series the scheduler and
    the pool recorded since M7, the API's own, the personas by state, the
    latest self-test scores, and both sidecars' series merged in; behind
    the admin scope, or on `server.metrics_bind` without a key.
    `/readyz` checks the database, a ready persona and a sidecar.
  - `tests/api-client`: the document checked by an outside validator and a
    TypeScript client generated from it, which the new compose end-to-end
    test (`tests/e2e/api.sh`) fetches a page with through both engines.
  - `docs/runbooks/api.md`.
- M7, the scheduler, pacing, block handling and escalation:
  - A new crate, `kage-scheduler`, over rules in `kage-core` that take
    time as an argument (`kage_core::schedule`) and are mutation-tested.
    A request waits for a persona and its slot: synchronous work before
    jobs, then first come first served, under the caps
    `scheduler.max_browser_sessions` and `scheduler.max_http_inflight`
    and the domain's own concurrency and requests per minute.
  - Pace: a persona that fetched a page from a domain keeps that domain's
    work for its visit, in bursts and breaks at its own factor, with a long
    break after a few bursts (`visit_bursts`, `visit_break_ms` in the
    pacing profiles); the daily cap turns at the persona's own midnight;
    each persona has a day of its own, and `active_hours: enforce | prefer
    | ignore` per domain says what it means; no two personas start in the
    same moment.
  - Persona selection by the score of spec §8.2 over the personas that may
    serve, away from the network of a persona that was just blocked.
  - Retries on another persona after a drawn pause; cooldowns from the
    policy scaled by the confidence of the signature that matched, with a
    floor and a jitter; a pause for a domain after server errors in a row;
    the circuit breaker in `domain_breakers` with one trial after its
    pause and a doubling pause; `domain_paused` as an alert.
  - Under `render: auto` a block on the http path moves the request to
    the browser exactly once: the same persona's for a block a browser
    cures, another persona's after a refusal.
  - One attempt on either path (`PathExecutor`): the http path with the
    persona's client, cookies and the previous page as `Referer`; the
    browser path with a human dwell, a scroll depth from the attempt's
    seed and a wandering pointer, cookies handed over before and after,
    the redirect chain checked against the SSRF guard, a detected
    interstitial given `browser.challenge_wait_ms` to resolve, and the
    browser closed after a block. Every attempt stores its seed.
  - The forwarder (follow-up F10): the one proxy every persona's browser
    and http client is given. The provider's credentials stay in the kage
    process, every byte is counted per persona and domain
    (`bandwidth_usage`), and it relays nothing the SSRF guard refuses,
    nothing for a persona that may not send, and nothing new while a leak
    is on record or the budget is used up.
  - The bandwidth budget (decision D5): `bandwidth.monthly_cap_gb` (250)
    per billing term, judged on the larger of Kage's count and the
    provider's; `bandwidth_budget_warning` at 80 % with the projected
    day, `bandwidth_budget_exhausted` and a hard stop at the cap.
  - One owner of persona contexts (follow-up F27): a persona's browser
    stays open through its visit and `scheduler.context_idle` after it,
    and warm-up visits and self-tests ask the scheduler first.
  - `kage fetch <url>`: one request through the whole pipeline, in
    sentences or as JSON. `kage serve` runs the scheduler, the forwarder
    and the budget; `kage config check` reports them.
  - Metrics of the scheduler and of attempts (spec §20), recorded through
    the `metrics` facade.
  - A compose end-to-end test of the fetch pipeline with real browsers on
    a world of its own (`tests/e2e/fetch.sh`, `deploy/compose.e2e.yaml`).

- M6, the persona manager and session binding:
  - A new crate, `kage-persona`. A proxy that is usable gets one persona,
    generated from the observed geo record of its address: time zone,
    a position near the lookup's coordinates, the country-carrying locale
    and the language list a stock installation of that browser ships with
    in that country (which differs between Chrome and Firefox), an entry
    of `personas.mix` drawn by what the pool and the country are short of,
    and a screen class from a seeded table that the generator is asked
    for by exact bounds. The sidecar's fingerprint is stored whole. The
    persona's seed, in its own column, is what every draw hangs on.
  - A persona follows its proxy: cooling in backoff, a new time zone and
    position when the geo record moves, new locale and languages and a
    cooling until a self-test passes when it moves across a border, and
    retirement with the proxy, whoever replaced it. A retired persona's
    sessions end and its http cookies are deleted at once; its profile
    directory is archived after ten minutes and the archive deleted
    after `personas.retention_days`. `kage serve` runs the manager.
  - Sessions: ids unique per API key, pinned to the least loaded ready
    persona, with an idle and a maximum lifetime (`sessions.*`).
  - Per-domain state on the persona's own calendar: cooldowns after a
    block, the daily cap until local midnight, block counters.
  - The http cookie jar belongs to the persona (`http_cookies.persona_id`),
    and cookies move between its browser context and its http jar in both
    directions, unless its profile is not its browser's major.
  - Warm-up (`personas.warmup`, on by default): a new persona visits a few
    popular neutral sites in its own browser during its first hours and is
    given real work only after three of them or twelve hours.
  - Self-tests per persona, every 24 hours with a jitter of its own, only
    against the operator's own echo and pages; a failure cools the persona
    and raises `http_selftest_failed` or `browser_selftest_failed`, a run
    that cannot read its test site changes nothing. A health probe now
    presents as the persona behind the proxy it checks.
  - `kage persona list|show|retire|selftest|regenerate`, and `--persona`
    on `kage selftest http` and `kage selftest browser`.
  - Pacing: a persona's own factor, log-uniform in 0.8 to 1.25 from its
    seed, for the median and the 95th percentile of its gaps.
  - The replacement budget counts per subscription term when the provider
    reports one. `webshare.accepted_auto_replace` names the automatic
    replacement settings that raise no alert (default
    `auto_replace_invalid_proxies`). The geo record keeps the lookup's
    coordinates.

- M5.1, page reads without user activation:
  - The Chromium engine reads a page over its own debugger session:
    title, text, DOM, selector waits, storage and the measurements of the
    behavior engine are evaluated with `Runtime.evaluate` in an isolated
    world of the engine's own, without the user-gesture flag the driver
    sends. The driver keeps the launch, navigation and its waits, and the
    input of `human: false` steps.
  - The pinned Camoufox build runs with upstream's Juggler fix backported
    into its `omni.ja` (`scripts/patch-camoufox-juggler.mjs`, ADR 0010),
    in the image and after `just setup-camoufox`.
  - The coherence probe compares `navigator.userActivation` and a new
    `AudioContext` with the trusted input events it received:
    `automation.user_activation`, a hard failure, and
    `automation.audio_autoplay`, a warning.
  - The fixture site's activation recorder (`/activation/`) and a parity
    test on both engines: an untouched page is not active and its
    `AudioContext` is suspended at `load`, 300 ms and 4 s later, with the
    captures taken; a click activates it.

- M5, the Firefox engine and the behavior engine:
  - The Firefox engine: Camoufox `v152.0.4-beta.30`, fetched by URL and
    checksum, one browser per persona on its own X display with a
    persistent profile and an authenticated proxy. A Firefox persona claims
    Windows or macOS; the claim was measured coherent in the window, every
    kind of iframe and both kinds of worker, fonts and WebGL included
    (`docs/runbooks/engine-firefox.md`). The fingerprint is generated once
    from the persona's seed and persisted as the browser's whole
    configuration; an open generates nothing. The graphics card is drawn
    from the launcher's table of real devices without the rows that name
    another system's renderer or a software one.
  - The behavior engine, shared by both engines: mouse paths (curved, timed
    by Fitts' law, with tremor, overshoot and correction), wheel scrolling
    in flicks with reading pauses proportional to the text in view, dwell
    from a log-normal, typing with per-key timing, modifier keys and
    optional typos, and an idle hand that wanders. Each persona has its own
    motor profile from its seed; each request its own recorded seed.
  - Input goes through the mouse and keyboard of the context's own X
    display (XTEST), not through a browser driver, on both engines, with
    the keyboard layout of the persona's locale.
  - `navigate` takes `behavior`: scroll depth, human dwell, wander, and the
    entry strategies `none`, `direct`, `link` and `search_engine`, which
    arrive by a real click with the browser's own `Referer`.
  - The flow endpoint: the v1 actions (`goto`, `click`, `type`, `press`,
    `scroll`, `wait_for`, `select`, `hover`, `back`, `extract`,
    `screenshot`, `pdf`, `assert`) streamed as NDJSON; `SidecarClient::flow`
    in `kage-browser`.
  - An engine parity suite: the same contract, capture and behavior tests
    run against both engines.
  - Both images announce a desktop to their browsers: a work area smaller
    than the screen and a sound server with an output and an input
    (follow-ups F9 and F12 of M4).
  - The coherence probe measures fonts and WebGL in every scope and
    reports what surrounds the browser (work area, media devices, audio).
  - `just capture-browser-fingerprint firefox`, the capture
    `tests/fixtures/fingerprints/browser/firefox-152.json`, and Firefox 152
    recorded as browser-only on the http path (its TLS offers one cipher
    suite fewer than the newest profile; a stock Firefox 152.0.4 measures
    the same as the Camoufox build).
  - `just setup-camoufox`, `kage selftest browser --engine firefox`,
    `engines.firefox.browser_major`.
  - The live browser self-test covers the Firefox engine, with its
    recorded baseline `tests/fixtures/selftest/firefox-152-live.json`. The
    judge of bot.sannysoft.com reads that page's Chrome row by the browser
    the page saw: a Firefox has no `window.chrome`.

- M4, the browser sidecar and its Chromium engine:
  - `@kage/contract`: zod schemas for every endpoint of the sidecar
    (health, metrics, persona generation, contexts, navigate, flow, state
    export and import, self-test), the OpenAPI document emitted from them
    and committed (`sidecar/packages/contract/openapi.json`), and a check
    that fails a change which breaks clients without a new major of the
    contract (`just contract-check`, part of `just ci`).
  - The sidecar server: every route behind the shared secret, bodies
    validated in and out, Prometheus metrics, a context manager with a hard
    cap, idempotent opens, idle close and browser recycling, and artifacts
    written to the shared volume with their checksum.
  - The Chromium engine: real Chrome stable, pinned by version and package
    checksum, headful on one X display per persona, with a persistent
    profile and an authenticated proxy. Loopback goes through the proxy and
    WebRTC sends nothing around it. Chrome's sandbox stays on.
  - A chromium persona claims the system its Chrome runs on, Linux, and is
    made by how the browser is launched, with no script in any page
    (ADR 0009). `engines.chromium.allow_cross_os_claims` exists and is off.
  - `navigate` with waits and captures that a page cannot notice: DOM, raw
    body, headers, redirect chain, XHR and fetch bodies, the browser's log,
    timing and challenge signals. Screenshots and PDFs are files on the
    artifacts volume; a capture with a visible side effect is opt-in and
    named in the result.
  - `state/export` and `state/import` in the shape of an `http_cookies`
    row, so a session moves between the http path and a browser.
  - The self-test endpoint and its pages: a coherence probe (window,
    frames, workers, request headers, cache), the fingerprint echo, and
    readers for bot.sannysoft.com and CreepJS. Third-party pages are loaded
    only on request.
  - `kage-browser`: Rust types generated from the committed OpenAPI
    document at build time, a client with timeouts and retries on
    connection errors only, the post-hoc SSRF check of a navigation's
    redirect chain, and a contract test that fails when the document and
    the client drift apart.
  - `kage selftest browser`: runs the self-test for one proxy through the
    sidecar. `selftest.browser` in the configuration names the pages.
    `--idle-before` leaves the context untouched first, and the gated live
    check uses it to measure what an idle Chrome sends by itself
    (`KAGE_LIVE_IDLE_SECONDS`).
  - The fingerprint echo serves `/browser`, a page that makes a real
    browser show its navigation, `fetch()` and `XMLHttpRequest` requests;
    `just capture-browser-fingerprint` records them. Chrome 155 is recorded
    and is browser-only on the http path: its TLS fingerprint is newer than
    any emulation profile (`BROWSER_ONLY_MAJORS`).
  - The Chromium sidecar image and its hardening: non-root, read-only root
    filesystem, no capabilities, and a seccomp profile derived from
    Docker's default that lets Chrome's sandbox work. The stack smoke test
    checks it with a context open.
  - Runbook `docs/runbooks/engine-chromium.md`.

- M3, the http path:
  - `kage-http`: fetches a page through a proxy with wreq, looking like the
    browser a profile names. A client factory keeps one client per proxy and
    profile; wreq-util supplies TLS and the HTTP/2 settings, and Kage writes
    the complete header list itself, in the browser's order and spelling,
    for Chrome and Firefox, over HTTP/2 and HTTP/1.1, for a page and for its
    stylesheets, scripts and images. `Sec-Fetch-Site` follows the referrer
    over the whole redirect chain, and the `Referer` that goes out follows
    the browsers' default policy.
  - Caller headers are checked against a denylist. A header that belongs to
    the browser's identity (`User-Agent`, `Accept-Language`,
    `Accept-Encoding`, `Cookie`, every `Sec-*` and others) is refused with
    an error that names it, never dropped silently.
  - Redirects are followed by Kage, ten at most by default, and every hop
    passes the SSRF guard again; the refused hop is named. The body is read
    up to `http.max_body_bytes`, and the result says when it was cut.
  - A cookie jar with the rules browsers apply (`SameSite`, `Secure`, the
    `__Secure-` and `__Host-` prefixes, the Public Suffix List, limits and
    eviction), stored in Postgres per proxy (migration 0009,
    `http_cookies`). It survives a restart, is never handed to a
    replacement proxy, and forgets session cookies after
    `http.session_cookie_idle`.
  - Timing per phase: tunnel (`connect_ms`), TLS handshake (`tls_ms`), first
    byte and total. The health probe records the first two per proxy, and
    `kage proxy health` shows them, so a proxy that is slow to set up a
    connection can be told from one that is slow to answer.
  - Subresource emulation (`http.fetch_subresources`, off by default): after
    a page, its own site's stylesheets, scripts and icon are fetched the way
    a first paint would, with seeded pauses and a freshness cache. Assets of
    other sites are never fetched.
  - The profile mapping of spec §6.1: (engine, browser major, OS) to a
    wreq-util profile, for the newest eight majors of Chrome and Firefox. A
    test enumerates wreq-util's profiles and fails when a configured engine
    major has none. `engines.chromium.browser_major` and
    `engines.firefox.browser_major` name the engines' majors.
  - A fingerprint echo inside `kage-http`: a TLS server that reports the JA4
    of the ClientHello, the HTTP/2 fingerprint and the request headers in
    wire order. `kage echo serve` runs it; the compose profile `echo` adds
    it to the stack.
  - The fingerprint gate: the JA4, the HTTP/2 fingerprint and the header
    order of all 48 mapped profiles are recorded in
    `tests/fixtures/fingerprints/` and compared on every change in
    `just ci`, over loopback. A dependency bump that moves one fails there.
  - `kage selftest http --proxy <id> --profile <name>`: the same comparison
    through a real proxy, against the operator's echo
    (`selftest.http.echo_url`) or, on demand only, a third-party one. The
    server never asks a third-party echo on a timer.
  - New operator alerts: `http_selftest_failed`, `http_profile_missing`.
  - Configuration: new sections `http`, `selftest` and `engines`.
  - `docs/runbooks/fingerprint-echo.md`; a gated live check of the
    fingerprint through two real proxies (`tests/live/http-selftest.sh`).
  - The coverage gate now includes `kage-http`.

- M2, proxy provider, pool, health and replacement:
  - `kage-proxy`: the `ProxyProvider` trait with two implementations. The
    Webshare client (on wreq, no second TLS stack) reads the proxy list page
    by page, requests and follows replacements, reads the log of replaced
    proxies, the account (plan, replacement quota, automatic-replacement
    settings, stock per country) and hourly traffic. It keeps its own request
    rate below Webshare's limits, waits out a 429, and never sends a request
    that changes something twice. The static list provider serves a fixed
    list from `KAGE__PROXIES__STATIC_LIST`, for tests and other vendors.
  - The pool: stored proxies are kept in step with the provider every
    `proxies.sync_interval`. A proxy missing from the list is retired at once
    only when the provider's own log confirms it, otherwise after three
    syncs, and never on the word of an empty or far too short list.
  - The pool state machine of spec §7.3 as pure functions with property
    tests: three failed checks send a proxy into backoff (1 min doubling to
    1 h, jittered), one probe follows every backoff, and a proxy is replaced
    only after three backoff cycles and six hours of failing without a break
    (`proxies.replace_after`), within `proxies.replacements_per_month`. The
    budget is enforced in Postgres, so the server and the CLI cannot overspend
    it together. Replacements ask for the same country.
  - Health checks, each proxy on its own jittered schedule: reachability,
    latency and exit address through the provider's own echo (a second echo
    is tried once before a failure counts), a leak check against the host's
    own address, a geo lookup of the exit address on the first check, on an
    address change and once a day, and optional IP reputation lookups
    (AbuseIPDB, off without a key). When more than half of the pool fails at
    once the failure counters freeze: the cause is on the path.
  - A proxy that lets the host's own address through is parked and sets the
    pool-wide `egress_unsafe` flag, which later milestones must honor before
    dispatching anything. It clears when a probe through that proxy shows a
    distinct exit address, or with `kage proxy egress --clear`.
  - Proxy user names and passwords are encrypted at rest with
    XChaCha20-Poly1305 under `KAGE__SECRETS__MASTER_KEY`, each value bound to
    its proxy and its field.
  - `kage proxy list`, `kage proxy health`, `kage proxy replace` and
    `kage proxy egress`, as tables or with `--json`; they may run next to the
    server. `kage serve` syncs the pool and runs the health checks when a
    provider is configured; proxies stored from an earlier provider are
    still health-checked when none is.
  - New operator alerts, stored as health events: proxy leak, unsafe egress,
    geo mismatch, bad reputation, suspicious usage type, replacement budget
    exhausted, replacement failed, pool outage suspected, pool capacity low,
    suspect provider list, provider replaced a proxy, provider
    auto-replacement enabled, provider account, provider sync failed, host
    address unknown.
  - Configuration: new `proxies` section, more keys under `webshare` and
    `reputation`, the secret `KAGE__PROXIES__STATIC_LIST`. The provider is
    chosen by `proxies.provider` (`auto` by default: Webshare when its key is
    set, else the static list, else none).
  - `docs/runbooks/proxies.md`; a gated live check of the real proxy list
    (`just test-live`, `tests/live/proxy-health.sh`).
  - The compose stack and `just dev` pass `KAGE_WEBSHARE_API_KEY` and
    `KAGE_ABUSEIPDB_KEY` from `deploy/.env` on when they are set. The smoke
    test never uses them.

- M1, core domain, configuration and store:
  - `kage-core`: the domain model of spec §5 (proxies, personas, sessions,
    requests, attempts, results, artifacts, jobs, keys, events) with typed
    UUIDv7 ids, `Outcome` and the block report.
  - Domain policies (`policies/domains.yaml`): each field is inherited from
    the exact host, then its parent domains from nearest to furthest, then
    `defaults`; per-outcome cooldowns plus a `short` cooldown; pacing
    resolution request, then domain, then default, with `pacing_locked`.
  - Pacing profiles (`policies/pacing-profiles.yaml`) with seeded, replayable
    samplers: log-normal by median and p95 (shifted, so a `min` leaves neither
    a spike nor an edge at the floor), uniform, and bursts with breaks.
  - Block classifier: signatures as data (`policies/block-signatures.yaml`)
    with matchers on status, headers, cookies, body, URL and browser signals,
    covering Cloudflare, Akamai, DataDome, HUMAN, Kasada, Imperva, AWS WAF,
    F5, reCAPTCHA, hCaptcha, generic statuses and soft blocks. Each rule says
    whether a match is retried, escalated to the browser and how long the
    persona cools down; every verdict lists the markers that fired. A
    vendor's cookie on a good page is a hint, never a block. 44 fixtures
    under `tests/fixtures/blocks/`, all synthetic and marked as such.
  - SSRF guard as pure functions: denied address ranges, name rules, literal
    IP targets behind `security.allow_ip_targets`, and a redirect chain that
    re-checks every hop, records `https` to `http` downgrades and names the
    hop it refuses.
  - URL normalization into a dedupe and cache key (spec §13), including
    RFC 3986 percent-encoding normalization. Requests keep the URL as
    discovered.
  - Configuration: `kage.yaml` layered with `KAGE__SECTION__KEY`, secrets
    only from the environment or `_FILE` variables, and `kage config check`,
    which prints the effective configuration with secrets redacted.
    `deploy/kage.example.yaml` lists every key.
  - Policy hot reload: a changed file is validated and swapped in; an invalid
    one keeps the last good policy and raises an alert, stored as a health
    event.
  - `kage-store`: migrations for the 18 tables of spec §18, repositories with
    compile-time checked queries and committed offline data (`.sqlx/`), and
    the content-addressed artifact store with gzip for text and a retention
    job.
  - `kage migrate` (and `--check`); `kage serve` now requires a reachable,
    migrated database and valid policies. The compose stack runs the
    migrations in a one-shot `migrate` service.
  - `just sqlx-check`, `just sqlx-prepare`, `just config-check`; the coverage
    gate now includes `kage-store`.

- M0, repository scaffold and CI gates:
  - Cargo workspace (edition 2024, Rust 1.99.0, workspace lints) with the
    `kage` binary and eight library crates. `kage serve` exposes `/healthz`;
    `kage healthcheck` probes it for the container healthcheck.
  - Sidecar pnpm workspace (TypeScript strict, ESM) with the `contract`,
    `engine-core`, `engine-chromium`, `engine-firefox` and `server` packages.
    The server exposes `/v1/health`; the `ENGINE` variable selects the engine
    package; both engines are stubs.
  - `justfile` with every dev and CI command; `just ci` runs everything a
    pull request runs.
  - Dockerfiles for `kage` and both sidecar variants, and a compose file with
    Postgres 17, healthchecks and hardened containers.
  - GitHub Actions: `ci.yaml`, `nightly-live.yaml` (skeleton) and
    `release.yaml`.
  - Supply-chain gates: cargo-deny, cargo-audit, pnpm audit, a license policy
    for the sidecar, gitleaks, Trivy, CycloneDX SBOMs, and a check that fails
    when `openssl-sys` is in the Rust dependency graph.
  - Coverage gate: at least 80 % line coverage on `kage-core`, `kage-proxy`,
    `kage-crawl`, `kage-extract` and `engine-core`.
  - README with a responsible-use section, dual MIT / Apache-2.0 license
    files, CODEOWNERS and the repository runbook.
  - Exact dependency pins re-verified and recorded in `docs/versions.md`.
  - ADR 0008 (proposed): AGPL-licensed `ua-parser-js` in the Firefox engine
    dependency tree.

### Security

- Kage takes a file a sidecar wrote only as the sidecar describes it
  (security review S1, `docs/security-review.md`). Until now it read
  whatever path below the artifacts directory a sidecar named, following
  links, and ignored the size and the SHA-256 the sidecar sent with it: a
  sidecar that was taken over could name a link to Kage's own
  `/proc/self/environ` or a secret file, and Kage stored that file as the
  request's screenshot. Now the file must lie below `sidecar/` with a real
  path that stays there, be a plain file (opened without following a link
  and without waiting on a pipe), hold at most 128 MiB, and have the size
  and the SHA-256 named; anything else is not taken. `libc` is a direct
  dependency of `kage-scheduler` on Unix for the two flags.
- The SSRF guard judges an IPv4-translated IPv6 address
  (`::ffff:0:a.b.c.d`, RFC 2765) by the IPv4 address inside it, as it
  already judged the IPv4-mapped, IPv4-compatible, NAT64 and 6to4 forms:
  `http://[::ffff:0:7f00:1]/` is loopback (security review G6).
- `webshare.base_url` and `reputation.base_url`, the roots the provider's
  and AbuseIPDB's keys are sent to, must use `https`; plain `http` is
  accepted only to `localhost` and the loopback addresses.
- Kage reads at most 128 MiB of a sidecar's answer (`MAX_ANSWER_BYTES`):
  one that says it is longer is refused unread, one that does not say is
  cut off at the limit, and the call fails as an answer the contract does
  not describe. Until now an answer was read whole, so a sidecar that was
  taken over could fill Kage's memory.
- `kage persona selftest` and `kage selftest http|browser --persona`
  bind a forwarder of their own, as `kage fetch` does (security review
  G4). They handed the persona's browser the provider's proxy with its
  password, which then sat in the sidecar for the run. The stand-in
  self-tests of a proxy (`--proxy`), which have no persona the forwarder
  could name, remain the one exception.
- The sidecars are on an internal network of their own, `browsers`, with
  kage alone (security review L4). They were on the stack's default
  network, where a browser that was taken over could reach Postgres and,
  past the forwarder, the internet. Docker gives an internal network no
  gateway: a browser's only way out is kage's forwarder. `just hardening`
  refuses a sidecar on a network with a way out, the smoke test checks
  the running stack, the observability profile puts its collector on both
  networks, and `deploy/compose.dev.yaml` (kage on the host) keeps the
  sidecars on the default network too.

### Fixed

- On a slow machine a persona scrolls pages again. A browser hands a
  page its pointer moves and its wheel with the frames it draws, and a
  new document draws none for a while when the software renderer
  compiles its shaders: a quarter of a second on a workstation, more
  than half a second on a four-core cloud runner. The hand turned the
  wheel in that time, saw the page not move, and took it for a page that
  does not scroll: every page ended after its first flick with nothing
  read, and the page saw a pointer path of four moves. Now the hand acts
  on a page once it has drawn two frames (waited for at most 2 s, from
  the reader's world), and a flick that moves nothing is turned once
  more after the page draws before the page counts as one that does not
  go further. Found by the engines' parity suites on GitHub's runners;
  reproduced here with the browser's CPUs held to 0.6 of one. For the
  same reason a Chrome screenshot taken right after a load could fail
  with "Unable to capture screenshot": it now asks again for up to 2 s
  while the page has no frame to give.
- A batch or a crawl with several visitors no longer stands still for
  the long break of one of them while another reads (F54). The planner
  told a page that would rather be refused than wait five minutes to
  come back when the resting visitor did, as if the visitors in the
  middle of a page were not there, and the job worker then left the
  whole site alone until that time. Now a visitor that is reading counts
  from its slot, one that an earlier page waits for counts too, and a
  page is refused only when nobody it may have could start in time; a
  site left alone for `no_persona` is asked again when one of its pages
  ends. In the simulation of the load test, 200 pages under `human` with
  three visitors took a median of 146 minutes and take 61, as long as
  when every page may wait as long as it must; 50 pages took up to 79
  minutes (p95) and take 14. Outside batches the same rule holds: a
  request that would rather be refused waits for a persona that is in
  the middle of a page.
- The sidecar images keep no setuid or setgid file (Chrome's
  `chrome-sandbox`, the base image's `su`, `passwd`, `mount` and the
  rest). `no-new-privileges` already kept them from raising anything;
  they are no longer there. `just hardening` checks the Dockerfiles and
  every compose file against the container checklist, `just
  hardening-images` the built images, both in `just ci`.
- The sidecars' process metrics (`process_*`, `nodejs_*`) carry their
  `engine`: Kage merges both sidecars' metrics into one exposition, where
  each of these series was there twice, once from each sidecar, with
  nothing to tell them apart.
- RUSTSEC-2026-0367, -0368 and -0369 against `zip` 8.6.0 are ignored in
  `deny.toml` and `.cargo/audit.toml` until 2026-12-31 or the first
  `utoipa-swagger-ui` on `zip` 9: `zip` only unpacks the vendored Swagger
  UI bundle, pinned by checksum, when Kage is compiled, and the advisories
  are about extracting an attacker's archive.
- `rustls` 0.23.46 in place of 0.23.45 (RUSTSEC-2026-0346 to -0349,
  published 2026-10-14): the TLS of the fingerprint echo and of the
  database connection. Outbound requests to targets are wreq's and never
  used it.
- A job with `webhook.progress_every` was accepted and then failed in the
  worker with `validation_failed` when it was a flow, because the worker
  read the stored job back as a request and the stored job carries what
  the request did not (F46). The same test showed that a crawl never
  reported its progress at all: `job.progress` was queued only while
  other items of the job were open, and a crawl's list grows one page at
  a time. One function is now the only way a worker reads a stored job
  back, and a crawl reports like a batch.
- A file a browser saved instead of showing it (a gzipped sitemap in
  Chrome) was judged as a page with nothing on it: a soft block, which
  cooled the persona that asked for it down for the site and counted on
  the site's breaker. A navigation that was aborted and left neither a
  document nor a body is no page, and turns nobody away. Until M11 a
  second persona then asked for the next sitemap; a site has one scout
  now.
- `just mutants` takes the number of jobs (`just mutants 24`; one
  mutant at a time unless said, with what a parallel run needs written
  into the recipe), and the boundary of `crawl.skipped_extensions` that
  a mutant survived has its test (F47).

- A human `back` step of a flow (the keyboard's `Alt` and left arrow)
  reported success when the tab had no page to go back to, after watching
  five seconds of nothing, where the driver's `back` failed after one; and
  it did not see that it had left the page when the entry before had the
  address of the page it left and the browser had kept that document
  (measured on Chrome 155: a page that takes a campaign tag out of its own
  address). Both ways back now go through one watch that asks the page
  itself which document it shows: keys that led nowhere fail the step with
  "there is no page to go back to" within about a second, and a page that
  came back is arrived on, whatever its address (F38).
- A human `scroll` step of a flow on a page too long for the step's time
  scrolled until that time, finished the flick and the rest it was in, and
  was then failed by the same time ("scroll did not finish within 30000
  ms"), found by the live check of jobs on bot.sannysoft.com. It now stops
  two seconds before its step's time and sits out no rest past it: the
  page is scrolled as far as the time allows and the step succeeds. Give
  the step a longer `timeout_ms` to scroll further.
- One Firefox persona in thirty that claims Windows had no
  `navigator.oscpu` in its generated configuration and showed the engine
  host's `Linux x86_64` in its window. The generator now writes the stock
  value of the claimed system when the device record has none.
- The stand-in persona of `kage selftest browser --proxy` took its
  languages from the caller, and the live suite passed `de-DE, de, en` for
  both engines, a list no stock Firefox sends. Its time zone, locale and
  languages are now derived from the proxy's geo record, like a persona's.

- Reading a page no longer grants it user activation on either engine
  (spec §10.2): both drivers marked every evaluation as a user gesture, so
  a page nobody touched read `navigator.userActivation` as active about
  300 ms after `load` and Chrome let an `AudioContext` run.
- `kage-proxy/tests/reputation.rs` no longer fails by chance (follow-up
  F11): its windows were shorter than the spread of the first lookups for
  about one set of random proxy ids in four. The windows now cover the
  spread and the assertions are per address.

### Changed

- The YAML of `kage.yaml`, the policy files and the static proxy list is
  read by `serde-saphyr` 1.3.0 instead of `serde_yaml` over
  `unsafe-libyaml` (F45; RUSTSEC-2024-0449, which `deny.toml` no longer
  ignores). A file that loaded before can fail now, and the message says
  why: a key said twice in one mapping is an error with its line and
  column (the last one won before, silently); a merge key `<<` is an error;
  unquoted text that YAML reads as a number (`0123456`, `007`, `1_000`) is
  refused where text is expected, and `kage config check` names the key and
  says to write it in quotes; `1e400` and `.inf` are refused. A byte order
  mark is accepted now. A document nests at most 128 levels and holds at
  most a million nodes and 16 MiB of text, and a hostile one is refused in
  milliseconds. On a hot reload an invalid file keeps the last good policy
  and the alert gives the line. The shipped files read exactly as before.
- The shipped default of a domain's `robots` is `ignore` (it was
  `report`, which nothing acted on before M11). A reader never asks for
  `/robots.txt`, so with `report` as the default every site Kage is ever
  pointed at would have been asked for it. Set `robots: report` or
  `robots: enforce` for the sites whose verdict is worth one marked
  address; `defaults: { robots: report }` restores the old meaning for
  all of them.
- `cache_ttl_s` of a fetch request is optional (it was a number that had
  to be 0): left out, the site's policy decides; 0 is "never from the
  cache". `extract` of a fetch request is `{ markdown, links }` (it was
  free-form and refused). The error code `not_available_yet` is gone:
  nothing answers it any more.
- A crawl's sitemaps are asked for by the site's scout, which is
  remembered across crawls (`site_scouts`) and kept out of every fetch
  of the site, not by a persona chosen for each crawl. A scout the site
  turned away is not waited for and not replaced: the files it could not
  ask for are `no_scout`.
- A key's daily page budget counts the requests that were fetched: one
  the response cache answered is no page.

- `timeout_ms` of a browser attempt is the time to reach the page (the
  navigation, its waits, the challenge wait) and bounds nothing after it
  (F44). How long a persona goes on scrolling is a patience Kage draws
  anew for every page from the attempt's seed (`browser.patience`: floor
  6 s, median 38 s, p95 110 s, redrawn above 4 min, at the persona's pace)
  and sends with every navigation it makes: a fetch, an item of a batch, a
  page of a crawl, a warm-up visit (sidecar contract 1.3.0,
  `behavior.patience_ms`). The dwell follows in full, and the attempt is
  waited for as long as the three and a margin add up to. Before, the
  scrolling shared `timeout_ms`, and every page longer than that was left
  at the same instant: 56.0 s after it was asked for, six times of six, in
  both browsers. A consumer that needs the bottom of a tall page uses a
  flow's `scroll` step.
- The sidecar client waits for a navigation as long as that navigation may
  take and not as long as every call may (`navigation_bound`).

- `cargo deny` ignores RUSTSEC-2024-0449 (`unsafe-libyaml` is unmaintained)
  until 2026-12-31: the crate comes in through `figment` and `serde_yaml`
  and reads the operator's own configuration and policy files only. The
  advisory was published in October 2026 and failed the gate for every
  checkout. Moving the YAML reading to a maintained parser is follow-up
  F45 (M12).
- The forwarding headers (`X-Forwarded-For`, `Forwarded`, `X-Real-IP`,
  `True-Client-IP`, `X-Client-IP`, `CF-Connecting-IP` and the rest of the
  family) are on the caller-header denylist (F34).
- A flow's `back` and `wait_for url` no longer hang when the page comes
  back from the browser's cache, and a capture after `back` reports the
  page that came back (F21). A driver `back` with no history fails.
- `job_items.request_id` is no longer a foreign key (migration 0013).
- `server.bind` is `127.0.0.1:8080` unless set (was `0.0.0.0:8080`): the
  API listens on loopback by default (spec §19). The compose file sets
  `0.0.0.0:8080` inside the container and publishes the port on the host's
  loopback, as before. A `kage serve` outside compose that other machines
  reach needs `server.bind`, and a reverse proxy that terminates TLS.
- A stored result names the cookies a site set without their values
  (`[redacted]`) unless `security.expose_set_cookie` is on; the cookies
  themselves are in the persona's jar as before.
- Every request to the API but `/healthz`, `/readyz` and `/openapi.json`
  needs an API key.
- `scripts/check-npm-licenses.mjs` takes the project to check as an
  argument (the sidecar without one) and reads the `license-policy.json`
  next to it.
- The sidecars' `SIDECAR_CONTEXT_IDLE_MS` is 6 minutes in compose (was 2):
  Kage closes a persona's context itself, and the sidecar's limit is the
  backstop.
- Mutation testing of `kage-core` is a gate: `just mutants` fails under
  a score of 70 % (`scripts/check-mutation-score.mjs`). It takes about
  two hours and is not part of `just ci`.
- The Firefox engine refuses a Camoufox build whose `omni.ja` is not the
  one with the Juggler backport, and removes a profile's `startupCache`
  when the profile last started under another archive (a note,
  `omni.sha256`, in each profile directory). An existing developer
  install needs `just setup-camoufox` once.
- A Firefox persona answers `navigator.getAutoplayPolicy()` as a stock
  Firefox does (`allowed-muted`, `disallowed`) and keeps an `AudioContext`
  suspended until its user acts: the launch plan sets
  `media.autoplay.default` to Firefox's default, where the Camoufox build
  ships "allow". The probe's `automation.audio_autoplay` warns otherwise.
- A self-test against a probe page older than M5.1 reports
  `automation.user_activation` as a warning: update the copy on your echo
  host from `tests/fixtures/site/probe/`.
- The sidecar contract is 1.1.0: `behavior` on navigate and flow requests
  and on their results. Nothing was removed.
- `ua-parser-js` is overridden to its MIT 1.0.x line and the license
  exception is gone (ADR 0008). The release workflow does not publish the
  Firefox image: the Camoufox build bundles Microsoft's and Apple's fonts.
- The default persona mix is chromium on linux 40 %, firefox on windows
  45 %, firefox on macos 15 % (spec §6.1).
- A chromium persona's window sits below a 32 px top bar that its display
  announces, so `screen.availHeight` is smaller than `screen.height`.
- The sidecars need the shared secret on every route, the health endpoint
  included; the container healthcheck sends it.
- `sidecar` in the configuration gained each engine's URL, the timeouts
  and the connection retries.
- The JA4 the echo computes leaves GREASE out of the signature algorithms
  as well, which Chrome 155 now sends there.

- The health probe is built by `kage-http`. `proxies.health.profile` must
  name a desktop Chrome or Firefox profile (Edge, Safari, OkHttp and the
  rest are refused), and Firefox on Linux is refused; `kage config check`
  says so. The default (`chrome_149` on Windows) is unchanged.
- `kage proxy health` shows the time each proxy took to open the tunnel and
  to finish the TLS handshake, next to the total.
- `kage config check` validates the http path too and reports the profiles
  this build serves under `http`.
- `ProxyEndpoint` moved from `kage-proxy` to `kage-core`; `kage-proxy`
  still exports it.
- `KAGE__SECRETS__MASTER_KEY` must be 32 random bytes written as 64
  hexadecimal characters; any other value now fails at startup. `just setup`
  has always generated it in this form.
- The `proxies.username` column holds ciphertext (migration 0008). The
  migration adds the columns the pool state machine needs and lets a retired
  proxy share its provider id with its successor.
- `kage config check` also validates the proxy pool settings (the probe's
  emulation profile must exist in this build) and reports which proxy
  provider is in force.
- A secret variable that is set but empty no longer clashes with its `_FILE`
  form: the file is used.
- `kage serve` takes its listen address from `server.bind`
  (`KAGE__SERVER__BIND`) or `--bind`, and fails at startup when a required
  secret is missing. `deploy/.env` gained `KAGE_SIDECAR_TOKEN` and
  `KAGE_MASTER_KEY`; `just setup` adds them to an existing file.

[Unreleased]: https://github.com/Serpe-nt/Kage/compare/v3.0.4...HEAD
[3.0.4]: https://github.com/Serpe-nt/Kage/compare/v3.0.3...v3.0.4
[3.0.3]: https://github.com/Serpe-nt/Kage/compare/v3.0.2...v3.0.3
[3.0.2]: https://github.com/Serpe-nt/Kage/compare/v3.0.1...v3.0.2
[3.0.1]: https://github.com/Serpe-nt/Kage/compare/v3.0.0...v3.0.1
[3.0.0]: https://github.com/Serpe-nt/Kage/compare/v2.2.1...v3.0.0
[2.2.1]: https://github.com/Serpe-nt/Kage/compare/v2.2.0...v2.2.1
[2.2.0]: https://github.com/Serpe-nt/Kage/compare/v2.1.0...v2.2.0
[2.1.0]: https://github.com/Serpe-nt/Kage/compare/v2.0.4...v2.1.0
[2.0.4]: https://github.com/Serpe-nt/Kage/compare/v2.0.3...v2.0.4
[2.0.3]: https://github.com/Serpe-nt/Kage/compare/v2.0.2...v2.0.3
[2.0.2]: https://github.com/Serpe-nt/Kage/compare/v2.0.1...v2.0.2
[2.0.1]: https://github.com/Serpe-nt/Kage/compare/v2.0.0...v2.0.1
[2.0.0]: https://github.com/Serpe-nt/Kage/compare/v1.0.2...v2.0.0
[1.0.2]: https://github.com/Serpe-nt/Kage/compare/v1.0.1...v1.0.2
[1.0.1]: https://github.com/Serpe-nt/Kage/compare/v1.0.0...v1.0.1
[1.0.0]: https://github.com/Serpe-nt/Kage/releases/tag/v1.0.0
