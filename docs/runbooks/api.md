# The API: keys, fetching, sessions, admin

How the public API of M8 is used and operated (spec §16, §19, §20). The
contract is the OpenAPI document: `/openapi.json` on a running server,
`crates/kage-api/openapi.json` in the repository, `kage openapi` on the
command line, and Swagger UI at `/docs` for a key with the `admin` scope.

## Where it listens

`server.bind` is `127.0.0.1:8080`. The compose file runs the server on
`0.0.0.0:8080` inside its container and publishes that port on the host's
loopback (`KAGE_PUBLISH_ADDR`, `KAGE_PUBLISH_PORT`).

The API speaks plain HTTP. Every request but `/healthz`, `/readyz` and
`/openapi.json` needs a key, but a key on a plain connection is a key
anyone on the path can read: to serve other machines, keep the port on
loopback and put a reverse proxy that terminates TLS in front of it. Kage
warns in its log when it is started beyond loopback.

No CORS header is sent, so no page of another origin can read the API from
a browser. `server.cors_allowed_origins` names the origins that may
(`https://console.example.org`: a scheme, a host, an optional port); the
API never allows credentials and never answers `*`.

## The first key

A deployment starts without keys. The first one is made at the command
line, which works on the database and needs no running server:

```bash
docker compose --file deploy/compose.yaml exec kage \
    kage key create --name operator --scope admin
```

It prints the token once: `kage_<keyid>_<secret>`. Kage stores the SHA-256
of the secret and cannot show it again. Send it as `Authorization: Bearer
<token>`.

| Command | What |
|---|---|
| `kage key create --name N --scope S [--scope S …]` | Make a key. `--requests-per-minute` (60), `--max-concurrent` (4), `--daily-page-budget` (none). `--json` for one document. |
| `kage key list [--all]` | The keys, without tokens. `--all` includes disabled ones. |
| `kage key revoke <id>` | Disable a key: it stops authenticating at once, and its running jobs are stopped as by a cancel within `jobs.lease` (a page under way is finished, a flow stops at its step; `error: key_disabled`). A queued or paused one ends at once with `key_disabled`, `failed` or, where it had read a page, `partial`, and asks for nothing. The row and its audit trail stay. |
| `kage key rotate <id>` | A new secret for the same key; the old token is dead at once. |

The same four exist as `POST /v1/admin/keys`, `GET /v1/admin/keys`,
`DELETE /v1/admin/keys/{id}` and `POST /v1/admin/keys/{id}/rotate`.

Scopes are independent. `admin` opens the admin endpoints, `/metrics` and
`/docs`, and nothing else: an operator who also fetches needs `fetch` too.

| Scope | Opens |
|---|---|
| `fetch` | `POST /v1/fetch`, `GET /v1/results/{id}`, `GET /v1/artifacts/{id}`, `GET /v1/policies/domains/{domain}` |
| `sessions` | `/v1/sessions`, and `session_id` in a fetch (beside `fetch`) |
| `jobs` | `POST /v1/jobs` for a batch or a flow, `GET /v1/jobs` (the key's own), `GET /v1/jobs/{id}`, its items, `POST /v1/jobs/{id}/cancel` |
| `crawl` | `POST /v1/jobs` for a crawl (beside `jobs`) |
| `admin` | `/v1/admin/…`, `/metrics`, `/docs` |

A key that leaked: `kage key rotate <id>` when its holder should keep
working, `kage key revoke <id>` otherwise, then read what it did:
`GET /v1/admin/audit` for admin calls, the `requests` table by
`api_key_id` for fetches.

## Limits

| Limit | Default | Answer when reached |
|---|---|---|
| Requests per minute, per key | 60 | `429 rate_limited`, `limit: requests_per_minute` |
| Requests in flight, per key | 4 | `429 concurrency_limited`; a fetch whose client hangs up gives its slot back and leaves the queue (F128) |
| Pages a day (UTC), per key | none | `429 budget_exhausted`; `Retry-After` is the time to midnight UTC. Every fetch that went to the scheduler is a page, whatever came of it: a `no_persona` counts, and so does a `409` after a wait. A flow is one page, however many of its steps capture. An answer from the cache, and a request refused before (a `409` at once), cost none |
| Open jobs (queued, running, paused), per key | `jobs.max_open_per_key` 20 | `429 jobs_limited` with `open_jobs` and `max_open_jobs`; `Retry-After` a minute. The jobs the key asked for: a fetch carried on as a job (`origin: sync_overflow`) is not one of them, nor its item a waiting item |
| Fetches carried on as jobs open (`origin: sync_overflow`), per key | `jobs.max_open_carried_per_key` 20 (at least 1) | the next `POST /v1/fetch` is `429 jobs_limited` with `open_carried` and `max_open_carried`, counted when it is accepted, before anything is fetched or spent; fetches still within `scheduler.sync_wall_time` are no jobs yet, so up to `max_open_carried_per_key + max_concurrent - 1` (23 by default) may be open; `Retry-After` a minute; wait for one to end or end it with `POST /v1/jobs/{id}/cancel` (one held by a breaker may wait up to `jobs.max_age`) |
| Items of a key's open jobs waiting, the new job's included | `jobs.max_queued_items_per_key`, unset twice `jobs.max_items` and at least 20 000 | `429 jobs_limited` with `queued_items` and `max_queued_items`; a crawl counts its `max_pages` from its acceptance, less the pages it has begun |
| Open sessions, per key | `sessions.max_open_per_key` 100 (at least 1) | a new session is `429 sessions_limited` with `open_sessions` and `max_open_sessions`; `Retry-After` a minute. Naming one that is open is never refused, and one that ended or expired is not counted; end what you no longer need with `DELETE /v1/sessions/{id}` |
| Requests per minute, all keys | `server.requests_per_minute` 600 | `429 rate_limited`, `limit: server.requests_per_minute` |

Every `429` has `Retry-After`. A minute's allowance is a bucket: a key
with 60 a minute may send 60 at once and then one a second. Every fetch a
key starts is a page, whatever came of it; a request that is refused
before it is a fetch (a `4xx` problem) is not. The one `409` that comes
after a wait, for a session's persona that became a scout meanwhile
(below), is a page. The limits of a key are part of the key: to change
them, make another key.

These limits protect the API. What protects the sites is the scheduler's
pacing (`docs/runbooks/fetching.md`), which no key can raise beyond the
bounds of D9 and no key can touch where a policy locks it. A request at
level 0 has no persona to pace: the site's own limits (its concurrency
and requests per minute, the breaker's pause) and these hold it, and a
site's `min_level` keeps it from the sites that should not see it.

## Fetching a page

```bash
curl --silent http://127.0.0.1:8080/v1/fetch \
    --header "Authorization: Bearer ${KAGE_KEY}" \
    --header 'Content-Type: application/json' \
    --data '{"url": "https://example.org/listing?page=2", "level": 3}'
```

**Every request names `level`**, 0 to 3, and one without it is refused
(`422 level_required`): 0 a plain HTTP client that says it is Kage, with
no persona; 1 a persona's http client (Firefox personas in this release;
a request only Chrome personas may serve is refused with
`level_unavailable`); 2 a persona's browser that loads the page and
leaves; 3 a persona's browser as a person. Below 3 Kage is not pretending
to be a person. A level below the site's `min_level` is refused
(`level_below_policy`), never raised, and nothing escalates: a block is
never retried at another level. What each level costs, what it refuses
and where its traffic leaves from is in
[levels-and-egress.md](levels-and-egress.md). The rest of this section is
level 3 unless it says otherwise.

The answer is `200` with the result whenever a fetch was made. A block is
not an HTTP error: `outcome` says `challenge_failed`, `forbidden`,
`rate_limited`, …, and `block` says who and how. `outcome:
"provider_error"` with a `reason` means that Kage has no answer of the
site to judge: `attempts` is empty where nothing was attempted, and has
the tries where the site was asked and the connection broke, for example
(`docs/runbooks/fetching.md` lists the reasons). A `4xx` problem document
means the request cannot be made as asked, and its `code` says why; nothing
was fetched then and nothing counted against the day's pages. The result
says the `level` it was made at; at level 0 its `persona` is null, and an
attempt's `persona` and `engine` are null and its `exit` says where it
left from (`pool` or `host`, never an address). There is no `escalated`
any more.

A fetch waits for the persona's pace and for the persona to behave on the
page, so it takes seconds to minutes. One that outlasts
`scheduler.sync_wall_time` (180 s) is answered `202` with the request's id:
it runs on, and `GET /v1/results/{id}` returns `202` until it ended and the
result afterwards. The id of every fetch is also in `X-Request-Id`.

`include` chooses what comes back and what is kept: `dom` (the document as
the browser had it), `raw` (the main response's body as text, read in the
encoding a browser takes for it: its byte order mark, the `charset` of its
`Content-Type`, its `<meta charset>` or XML declaration, else what its bytes
look like to a browser, windows-1252 or `Shift_JIS` for example; JSON, and XML
that declares nothing, is UTF-8; the
artifact keeps the bytes as they came, or, for a page of a Chrome persona
that Chrome hands over only as text, that text in UTF-8 with a byte order
mark in front), `headers`,
`extract` (what the page says, below), `xhr` (the responses the page's
scripts fetched), `screenshot`, `pdf`, `console`.
Without it a fetch returns `dom` and `headers` at level 2 and 3, `raw`
and `headers` at 0 and 1, where `dom`, `xhr`, `screenshot`, `pdf` and
`console` are refused (`level_include_conflict`): there is no browser. What was asked for is also
stored as artifacts for `artifacts.retention_days` (14) and named in
`artifacts`; `GET /v1/artifacts/{id}` streams one. A screenshot is WebP
unless `screenshot.format` says otherwise, except from a firefox persona,
whose browser encodes PNG and JPEG only: read the artifact's
`Content-Type`. `capture_notes` names a screenshot or PDF that is not what
was asked for: Chrome draws no picture of more than 16,384 pixels a side
(16,383 as WebP) and Firefox none of more than 32,767, so a full-page
screenshot of a larger page holds its first part (`cut`; at 1920 pixels
wide, 25,000 of its height in Firefox). A PDF has all of such a page. A PDF from Firefox is on the paper
of the persona's own browser, upright: US Letter where it claims Windows or
macOS, by the country of its locale where it claims Linux. Where
`pdf.format` (`a4` by default) or `pdf.landscape` asked for something else
it says so (`options_ignored`); ask for a Chrome persona
(`persona.engines: [chromium]`) where the paper matters. `not_taken` says
that there is no file, and why: the rest of the page is there, and asking
again may bring it. Firefox draws no picture of a page while a font of it is
on its way, and Kage waits 15 s for it.

Neither a screenshot nor a PDF waits for pictures a page loads as it is
scrolled to (`loading="lazy"`): one that has not come yet is missing there. A
PDF of its own holds few of them, as Chrome asks for none of them to print.
Level 3 scrolls through the page first, as a reader does; at level 2 ask for
`wait.extra_ms`, and for a full-page screenshot beside the PDF, which has
Chrome ask for the pictures further down.

### What a fetch costs, and what a request may shorten

At level 3 a persona in a browser does what a person does: it arrives,
reads, moves the pointer, scrolls, and leaves. With the shipped policy a
page of three screens takes about 33 s (median), which is about 100 pages
an hour per persona. At level 2 it loads the page, sends no input and
leaves after the policy's `min_dwell` drawn upward (one and a half times
it at the median); `behavior` is refused there. The rest of this section
is level 3's.

How long it stays is its own. It scrolls to the depth the policy or the
request names, or until its **patience** with the page is used up,
whichever comes first, and then dwells. Kage draws the patience anew for
every page (`browser.patience`: at least 6 s, 38 s in the middle, 110 s
for one page in twenty, never more than 4 min) and no request sets it. A
page of a screen and a half takes about 16 s, one of three screens 33 s,
one of six 45 s; a page of ten screens or of a hundred takes about 45 s
too (one in twenty over 100 s) and is left partway, at another moment
every time. The result's `behavior` says what the patience was
(`patience_ms`), how far down the page was when the scrolling ended
(`scroll_reached`) and what ended it (`scroll_ended_by`: `depth`,
`patience`, or `page` for a page that does not go further).

`timeout_ms` is the time to **reach** the page: the navigation, its waits
and a challenge's time to resolve. It bounds nothing after that. Until M10
the scrolling shared it, and every page longer than a minute's reading was
left at the same instant, 56 s after it was asked for: a signature. If you
need the bottom of a tall page, do not look for a longer timeout: use a
flow with a `scroll` step (see Flows), which goes where it says.

A request may ask for less, within the policy's bounds:

```json
{ "url": "https://example.org/listing?page=2", "level": 3,
  "behavior": { "scroll_depth": 0.3, "dwell_ms": 3000 } }
```

| `behavior` | A page takes (median, p95) | Pages an hour per persona |
|---|---|---|
| none: the policy's (scroll 0.6 to 0.9, a person's dwell) | 33 s, 59 s | about 100 |
| `scroll_depth: 0.3` | 15 s, 42 s | about 200 |
| `scroll_depth: 0.3, dwell_ms: 3000` | 11 s, 35 s | about 260 |
| `scroll_depth: 0, dwell_ms: 3000` | 5 s, 8 s | about 700 |

(Simulated with the behavior model of the sidecar on a page of three
screens, 800 visits each; a site's own load time comes on top. The pacing
profile's gaps between a persona's pages, and since M10 its rest between
leaving a page and asking for the next (0.7 s at least, 2.2 s in the
middle under `human`), are the larger part of an hour's count on most
sites.)

- `scroll_depth` is taken as given; `0` is no scrolling.
- `dwell_ms` is the middle of what the persona draws from, not a fixed
  time, and never below the policy's `min_dwell` (2 s unless a domain says
  otherwise). Left out, the persona dwells by its own habit (4.5 to 8.1 s
  in the middle, at most 45 s), above the same floor. The result's
  `behavior.dwell_ms` is what it dwelt.
- On every visit at level 3 the pointer comes over the page at least once,
  however short the dwell is (F724); a flow is no visit: a short stay on
  one of its pages may pass without a movement. The result's `behavior.moves`
  counts every movement, an idle hand's included. A page that is loaded and left with
  no input is level 2, which the caller asks for by name: a site that
  watches learns from it that the visitor is a script, so give such a site
  `min_level: 3`.
- `timeout_ms` below 15 000 is refused (`timeout_too_short`) at level 2
  and 3: a page that is slow to arrive needs that much. At level 0 and 1
  it may be as low as 1 000.
- A fetch may therefore take longer than its `timeout_ms`: reaching the
  page, then up to the patience, then the dwell. One that outlasts the
  server's wall time is carried on as a job (below), as before.
- A policy with `behavior_locked: true` ignores `behavior`, and one with
  `pacing_locked: true` ignores `pacing`; the result's `behavior` and
  `pacing` say what applied and whether the request's wish was ignored.

**A page at level 2 or 3 may hold too much.** Kage reads at most 128 MiB of
what a browser captured in one fetch, or in all the steps of one flow. A
request over that ends `provider_error` with the reason `answer_too_large`
after one attempt: the site was asked once, nothing of the page is kept,
and it is not tried again, since the next persona would be served as much.
A flow has done by then what its steps did (F304).

- What counts: the document, the `raw_body` with `raw` in `include`, the
  bodies of `xhr`, the links and the `console`; in a flow those of every
  step that captures a page and of the page it ended on. They count as JSON
  text: a quote, a backslash or a line break counts twice, and a body that
  is no text a third more. Screenshots and PDFs do not count.
- What to ask for less of: a smaller `xhr.max_bytes` or
  `xhr.max_responses`, or fewer `xhr.content_types`; no `raw`; in a flow
  fewer `extract` steps, or two flows in place of one. A smaller
  `max_body_bytes` helps with `raw` in `include` and in a flow that
  captures a page on its way. In any other request the document is read up
  to the operator's `http.max_body_bytes` whatever yours says.
- With the shipped limits (10 MB a document, 64 MB for all `xhr` bodies of
  a page) one page hardly gets there; a flow with many `extract` steps can,
  and so can a page where the operator raised `http.max_body_bytes`.

For a listing that is paged through, `scroll_depth: 0.3, dwell_ms: 3000`
is the setting that still looks like someone skimming. Keep the default
for a site that watches.

### What a page says: `extract`

`include: ["extract"]` returns what the page says beside (or instead of)
its markup:

```bash
curl --silent http://127.0.0.1:8080/v1/fetch \
    --header "Authorization: Bearer ${KAGE_KEY}" \
    --header 'Content-Type: application/json' \
    --data '{"url": "https://example.org/article", "level": 3, "include": ["extract"]}'
```

`extract` holds the `title`, `description`, `canonical`, `lang`, when the
page says it was published and changed, its `meta`, `opengraph`,
`twitter` and `jsonld`, its `links` (absolute, with `same_site`), and its
main content: `headings`, `text`, `markdown`, `word_count`. It is read
from the document the visit captured, so it costs no second request and
nothing a site could see. `extract: { "markdown": false, "links": false }`
leaves either out.

- The main content is what a reader would read: Firefox's reader-view
  rules, without navigation, side bars, footers and bylines. On a page
  that is a list of the same thing (a thread, search results) every one
  of them is content.
- Dialogs, menus, search fields and messages with `role="alert"` are left
  out as well, wherever they stand. A form that answers a flow with such a
  message has it in the page itself: ask for `dom` or `raw` beside
  `extract`.
- A page whose content is a table, a list or short paragraphs gives the
  rules no paragraph to score. When it has a `<main>`, that is its
  content whatever it holds (the owner's decision on F141, an amendment
  of D48 for `<main>`): the prices of a `<main><table>`, the items of a
  `<main><ul>`, a poem. Without a `<main>` such a page has the content
  the rules find, which may be none.
- `thin_content: true` says the main content has fewer than
  `extract.thin_words` (80) words. `word_count` counts what stands between
  white spaces, and every letter of a script that is written without them
  (Chinese, Japanese, Thai, Lao, Khmer, Burmese). At level 0 or 1 a thin
  page is usually built by scripts, or a wall stands in front of it: fetch
  it at level 2 or 3. The result does not guess which.
- `extract` is null when the fetch did not get its page (a block, a
  failure) and for a response that is no HTML document (a PDF, JSON, or
  bytes of no `Content-Type` that are no text: whatever has no
  `raw_body` has no `extract` either). A `204` without a `Content-Type`
  has an object with nothing read in it (`{"title": null}`) at levels 0
  and 1, and null at levels 2 and 3 (F611). Where there was a document and it
  could not be read, `extract` is null and `missing` names it: ask again.
- `links` are those a reader sees. At levels 2 and 3 the browser says
  which: a link a style sheet hides is left out, as a crawl leaves it
  out. At levels 0 and 1 only what the markup hides is known.
- A body cut at `max_body_bytes` (the request's, else the operator's
  `http.max_body_bytes`; never more than the operator's, at every level,
  a browser's page and a flow's included) is said: `truncated: true` on the result and its
  attempt, and `extract.truncated: "max_body_bytes"`; what `extract` says
  is said of the first part. `extract.truncated: "parse_time"` says the
  parse of the page stopped before its end: at its ten seconds (a page
  nested hundreds of thousands of elements deep), or once its tree held
  more nodes or attributes than the page has bytes (a hundred thousand in
  a shorter page). Neither is kept in the cache. Ask again with a higher
  `max_body_bytes` when the end of the page matters. At levels 2 and 3 a
  page is judged before it is cut to your limit, so a small one hides no
  block page. A small one saves no memory there either: Kage reads the
  document up to the operator's limit, as it does without a limit of
  yours, and lets go of the rest once it is judged. The counts in
  `block.evidence` are of what was judged. Three requests are judged by
  the first part only: one at level 0 or 1, one with `raw` in `include`,
  and a flow with a step that captures a page. There Kage may not recognise a block page that the
  limit cuts: a wall that only its little text gives away is judged by its
  status alone, and is `ok` with a status 200 (F88).
  `extract.truncated: "extract_size"` says what is extracted reached the
  most an extraction holds.
- The markdown says what the page says: marks in the text are escaped, so
  is a parenthesis in an address. Quotes, lists and tables nested deeper
  than sixteen are written as the paragraphs they hold, in the sixteenth,
  and emphasis nested as deep as its text.
- `title` is the document's `<title>`, as written; the headline is in
  `headings`, what the page says to social networks in `opengraph`. A
  headline that stands beside the main content is the first of `headings`
  and is not in `text` or `markdown`. On a page whose only `h1` is the
  site's name in its `<header>`, that name stands there.
- An exponent of digits and signs is written as in 10⁶, a footnote's bare
  number too (search for `10⁶` or `¹`, not `106` or `1`), and a fraction of
  a formula as `1/2`. Any other `<sup>` and every `<sub>` is its plain text.
- The quotation marks around a `<q>` are drawn by the browser and are not in
  the page, so `text` and `markdown` have its words without them:
  `<q>Yes</q>, she said` is `Yes, she said`. Marks the page itself holds stay,
  and a `<blockquote>` is a quote in the markdown (`> `).
- `published_at` and `modified_at` come from the page's metadata, else from a
  `<time>` with a `datetime` that says it is that date by its `itemprop`,
  its class or `pubdate`. A plain `<time>` is text like any other.
- A time with a zone is given in UTC; one without is given as the page
  wrote it. Kage invents no zone.

### The same page again: `cache_ttl_s`

A request with `cache_ttl_s` may be answered from the response cache:

```bash
curl --silent http://127.0.0.1:8080/v1/fetch \
    --header "Authorization: Bearer ${KAGE_KEY}" \
    --header 'Content-Type: application/json' \
    --data '{"url": "https://example.org/prices", "level": 3, "include": ["extract"], "cache_ttl_s": 600}'
```

The first one is fetched and kept for ten minutes. A later request that
asks for the same and accepts a result up to its own `cache_ttl_s` old is
answered with it: `cached: true`, `cached_at` (when the page was
fetched), `attempts: []`. Nothing is asked of the site, no persona
visits, the page does not count against the key's daily budget, and the
answer comes while the site is paused or every persona sleeps. It still
counts against the key's requests per minute. `behavior`, `console`,
`side_effects` and `capture_notes` of such an answer are those of the visit that got the
page (how far it was scrolled matters for what the document holds);
`pacing` is the request's own, with `waited_ms: 0`.

- **"The same" is strict.** Another `include` set, another `level`,
  other `wait`, `behavior`, `extract`, `screenshot`, `pdf`, `xhr` or
  persona hints, another method, body or header: each is another entry.
  No entry of 2.2 or older is served (the key is at version 4 in the
  release after it).
  A request for fewer parts is not served from a result with more.
  `timeout_ms`, `max_retries` and `pacing` do not matter.
- **A key's entries are its own.** Another key's identical request is a
  visit, unless the operator set `cache: { shared: true }` for the site
  (a site that shows everybody the same). Across keys the result does not
  say who fetched it (`persona: null`).
- **Only good pages are kept**: `ok` or `challenge_passed` with a `2xx`,
  not a page extraction called thin, not half a page (cut at
  `max_body_bytes` or at the time of its parse), and not one that lacks a
  part that was asked for and may come the next time, a body Kage could not
  store among them (`missing` says `not_kept`).
  A block is never served twice.
- **A body that is gone is no answer.** When the stored body of an entry
  is gone from the artifacts volume (a disk restored without it, a
  cleanup by hand), the next request is a visit, which fills the entry
  again; nobody gets `cached: true` without the body they asked for.
- **The site's `Cache-Control` does not count.** You asked for the copy, so a
  page sent with `no-store` is kept and answered from the cache like any
  other. Leave `cache_ttl_s` out where that is not wanted.
- `cache_ttl_s: 0` is "never from the cache", whatever the site's policy
  says. Such a visit is not kept either: a later request that accepts an
  older result still gets the entry from before it. More than the site allows (`cache.max_ttl`, a day unless
  configured, never longer than results are kept) is refused with
  `cache_ttl_too_long`; `maximum_s` says the most.
- A request in a session is never answered from the cache and never
  fills it, and says so when it asks (`validation_failed`).
- A crawl's pages fill the cache (when its `defaults` name
  `cache_ttl_s`) and are never answered from it: a page that is not
  visited is not open in the tab, and its links cannot be clicked. A
  second crawl of a site visits every page again.
- A flow has no part in the cache.
- Two identical requests at the same moment are one visit: the second
  waits for the first and is answered from what it stored (`cached:
  true`, `cached_at` the first one's). It counts against the key's daily
  budget while it waits, and no longer once it is answered so. When the first one's page is none
  the cache keeps, the second makes its own visit.

An operator sets the bounds: `cache.max_ttl` in `kage.yaml` for every
site, and per site in `policies/domains.yaml`
(`cache: { shared, max_ttl, ttl }`, where `ttl` is what a request gets
that does not name `cache_ttl_s`). `kage_cache_requests_total{result}`
counts `hit`, `miss`, `stored`, `bypass` (a result the cache does not
keep) and `joined` (a request that waited for an identical one under
way; it is then a `hit` or, when that one kept nothing, a `miss`).

### `robots.txt`

**Kage does not read `robots.txt`.** No reader opens that file, so the
request marks the address that makes it, and Kage has no setting that
would ask for it: no field of a request, no key of a policy and nothing in
a result speaks of it. Keeping to a site's rules is yours. Read them
yourself, and say what Kage may do there: a crawl's `allow` and `deny`,
`pacing`, `min_level` and the breaker in `policies/domains.yaml`, and
which addresses you ask for.

### A site's scout

One persona of the pool may be a site's *scout*: it reads none of the
site's pages, and makes the requests no reader makes. It asks for the
sitemaps of a crawl that wants them (`use_sitemaps`, `sitemaps`), and its
proxy is the address the site's level 0 traffic leaves by where the pool has no
plain exit of its own ([levels-and-egress.md](levels-and-egress.md)). One
address per site is marked so, and it is no reader's.

- A site has no scout until one is needed, and keeps the one it got. It
  needs a persona to spare: with a single persona, or when every persona
  has read the site within the last 30 days (`egress.scout_quarantine`),
  nobody asks. After the 30 days a persona that read the site may become
  its scout. A lone host persona (`egress.mode: direct`) is its own scout.
- A site's only Firefox is not taken as its scout while another persona
  can ask, nor the persona of an open session opened with a `domain` of
  the site (`POST /v1/sessions`) while anybody else can. One in such a
  session is taken when nobody else is left and the site needs a scout:
  for level 0 without plain exits of the pool's own, and when you ask for
  another scout while the site's is not ready. It is one the fewest keys
  hold, the key with the most sessions for the site not counted (F264):
  where that key puts its sessions does not move the draw, though other
  keys can raise the odds against one persona by opening sessions on all
  the others. The session whose persona is taken meets one `409` and opens
  another.
- A level 1 persona is not led by a redirect to a site whose scout it is:
  the attempt stops there (`redirect_scout`) and another persona makes it.
  A `POST`, or a request no other persona may make, ends `redirect_scout`;
  a session's request ends `409 session_persona_conflict`, after the
  session's own address was asked (a `POST` was sent). A browser follows
  redirects by itself: a persona it took to a page of a site whose scout
  it was is that site's scout no more.
- While a scout is not ready (its proxy is down, it is cooling), nobody
  asks for the site's sitemaps. Its level 0 requests need only its proxy,
  cooling or not: while that is down they wait or are refused
  (`plain_exit_unavailable`) where they leave by it. To give
  the site another scout, `POST /v1/admin/sites/{site}/scout` (any host of
  the site will do). The answer names the new scout and the one before,
  which from then on reads the site like any persona that asked it. One
  address more is then marked: do it for a scout that will not be back
  soon. `409 no_matching_persona` says nobody else may ask, and the site
  keeps its scout; retiring the scout also frees the site, and the next
  request that needs one chooses a new one. For up to 30 s after that a
  request at level 0 may still end `plain_exit_unavailable`.

### When a fetch takes longer than the server waits

A fetch that outlasts `scheduler.sync_wall_time` (180 s) is answered `202`
with the request's id and a `job_id`: from then on a job of one item
carries it on (`origin: sync_overflow`). Poll `GET /v1/results/{id}`; that
needs no more than the `fetch` scope. With the `jobs` scope the job itself
can be read (`GET /v1/jobs/{job_id}` says when it is `paused` and for
what) and cancelled: the cancel takes the fetch out of the queue at once,
the site is asked for nothing more, and `GET /v1/results/{id}` answers
`200` with `provider_error` and the reason `cancelled` (F109). A page
that was being read when the cancel came is finished and kept. Such a
fetch no longer ends with an error because its
site was paused or its persona asleep: it waits, as a job waits, for up to
`jobs.max_age`. It waits in the scheduler as a job's page does: when
nobody may read it within five minutes (every persona cooling or at its
daily cap on the site, the night), its job is `paused` with the reason
and the moment (`no_persona` and the end of the cooling, F130), and
nothing of it waits in the queue of synchronous requests.
A fetch at level 0 that holds your own `Cookie` or `Authorization` does not
wait so: Kage keeps no credential, so nobody could make it later. It ends at once
with `provider_error`, the `reason` it would have waited for and, when Kage knows
it, `retry_at`: send it again then (F536).

A fetch is not kept waiting for nobody: when every persona that may read
for it cools on the site or has reached its daily cap there until after
`scheduler.sync_wall_time`, it is answered at once with `provider_error`,
the reason `no_persona` and `retry_at`, the moment the first of them may
read again (F285). No page was asked of the site. A fetch that was blocked
once and has nobody for its retry waits as before, and gets a `202`.
**Send work that may wait that long as a job** (`POST /v1/jobs`): a job's page waits, and so does a fetch that was
carried on. A session's fetch waits for the session's persona alone, and is
told the same way.

A client that hangs up before the answer (its own timeout, a killed
`curl`) takes its fetch out of the queue: nothing is asked of the site
for it, the key's slot is free, and its request ends `provider_error`
with the reason `cancelled`; one that had made an attempt and waited for
the next keeps what that attempt ended with. A page that was being fetched
when the client left is finished and kept (F128). A client that wants the page
whatever happens waits for the answer, or for the `202`. If the server is stopped while it runs, the job worker of
the next start takes it up again under the same request id.

### JSON endpoints

When the data is what a page's own scripts fetch, fetch the page and ask
for `include: ["xhr"]`: the browser makes the requests as the page does,
with everything a page's request carries, and the responses come back in
`xhr` (`xhr.content_types` and `xhr.max_bytes` filter them). This works
with every persona, at level 2 and 3. One difference: an answer of another
origin that the browser kept from the page (no
`Access-Control-Allow-Origin`) is in `xhr` with a Firefox persona and not
with a Chrome one.

`level: 1` with `request_kind: "fetch"` or `"xhr"` sends one request
as a script's, without a browser: with the header order, `Sec-Fetch-*`,
`Accept` and `Priority` of a real `fetch()` or `XMLHttpRequest`, and the
page that makes it as its `Referer`, which the request must name. Any
other level refuses it (`level_kind_conflict`). It needs a persona with an
http path (in this release a Firefox persona; one that only Chrome
personas may serve is `level_unavailable`). It takes the headers a page's
script could set (`X-Requested-With`, `X-CSRF-Token`, a `Range`), not a
credential of your own (`Authorization`, `Cookie`), and sends them sorted
by name. A request to another origin than its page's is preceded by the
preflight a browser sends; a site that does not permit it ends the fetch
`provider_error`, `cors_refused`, before the request itself goes out (a
rate limit, a challenge or a server error in its answer is reported as on
any page). A page on `https` cannot ask plain `http` that way
(`mixed_content`); a redirect that leads there ends the fetch
`cors_refused`.
Without `request_kind` a request is a navigation, whatever its URL looks
like: Kage never guesses. A JSON endpoint that anybody may read can be
asked for at level 0, as a plain client.

### What only the http path sends

A `method` other than `GET`, a `body` and `headers` need level 0 or 1.
At level 2 and 3 they are refused (`level_needs_http`) rather than
dropped: a browser visit is a plain navigation, its address typed. Only a
crawl arrives from a page in a browser, by a click on its link.

**A `POST` is sent once.** What it does at the site would be done again by a
second one, so Kage does not repeat it by itself: not after a timeout, a server
error, a block or a proxy that failed, and not after a restart of the server.
The caller decides:

- Without `max_retries` there is one attempt, whatever `retries` the site's
  policy has. Where a `GET` would have been tried again, the result says
  `post_not_repeated` beside the outcome, and its attempt says what stopped it
  (`hop_exit_unavailable`, say). The `POST` may have arrived, also after a
  `timeout`: look at the site before you send it again.
- That holds as well for one that never left Kage or its proxy: it ends with an
  error, and is yours to send again.
- With `max_retries`, in the request or in a batch's `defaults`, Kage repeats
  it as often as you say, also where the first may have arrived. Give it for a
  `POST` that only reads (a search).
- A redirect with `307` or `308` asks for the same `POST` at another address,
  and gets it; after `301`, `302` and `303` a `GET` follows.
- A `POST` of a job whose server was killed while it was under way says
  `post_not_repeated` too, or `cancelled` or `expired` where the job ended so:
  it may have arrived all the same.
- Kage writes down that a `POST` goes out before it does. While the database
  is away none is sent.

At level 1, headers that are the persona's identity or the transport's
cannot be set (`header_denied` names the header): `User-Agent`,
`Accept-Language`, `Accept-Encoding`, `Cookie`, `Origin`, `Host`, every
`Sec-*` and `Proxy-*`, and the rest of spec §9's list. To speak another
language, ask for a persona of another country (`persona.countries`).
`Authorization` is refused the same way: a credential of your own is sent
at level 0 only. When a redirect leads to another origin (`http` to
`https` and `example.org` to `www.example.org` are others too), a header
that could be a credential, `X-Api-Key` or any name Kage does not know,
stays behind: ask for the final address.

At level 0 there is no persona to protect: the headers are the caller's
request as given, `User-Agent`, `Cookie` and `Authorization` included.
Only the transport's own, `Proxy-*`, the forwarding family
(`X-Forwarded-*`, `Forwarded`, `X-Real-IP`, …) and `Accept-Encoding` are
refused. When a redirect leads to another origin, ten of them go on
(F307): `Accept`, `Accept-Language`, `Cache-Control`, `Content-Language`,
`Content-Type`, `DNT`, `Pragma`, `Range`, `User-Agent` and
`X-Requested-With`. Everything else stays behind: `Cookie`,
`Authorization`, `X-Api-Key`, a `Referer`, any name Kage does not know.
(Level 1 sends its persona's own `User-Agent` and `Accept-Language`, and
takes your `Referer` along, shortened as a browser does. Where you name
none, the first page of a visit has none, and a later one names the page
the persona read before it on the site.) Without a
`User-Agent` of yours every address sees Kage's (`kage/<version>`, or the
operator's `egress.plain_user_agent`). **Ask for the final address**:
where `http://example.org/` leads to `https://www.example.org/`, name the
latter, or the page is asked for without your key. The result's `final_url`
names it. A redirect back to the origin you asked has all of your headers
again. Where your own `Cookie` is sent, it is the whole header: cookies the
redirects set are not added to it.

A header that belongs to the connection is refused at levels 0 and 1 (`Host`,
`Connection`, `Keep-Alive`, `Content-Length`, `Transfer-Encoding`, `TE`,
`Trailer`, `Upgrade`, `Expect`, `Via`), and at level 1 so are `Date`,
`Accept-Charset`, `Set-Cookie` and `Cookie2`.

A caller's `Cookie` and `Authorization` are never logged, and the stored
request keeps `[redacted]` in their place; a job refuses them
(`header_denied`). A header's name is taken as written: one with a space, a
tab or a line break around it is refused (`header_invalid`). See
[levels-and-egress.md](levels-and-egress.md#a-callers-cookie-and-authorization-at-level-0).

The value of every other header, `X-Api-Key` included, is kept readable
with the stored request, and with the job and its items when a job made it:
in the database and its backups, until they are deleted. A credential that
must not be kept goes in `Authorization` or `Cookie`, in a fetch at level 0.

## Jobs

`POST /v1/jobs` accepts work and answers at once; the work is done in the
background and read with `GET /v1/jobs/{id}` and
`GET /v1/jobs/{id}/items`; `GET /v1/jobs` lists the jobs of the key. It
needs the `jobs` scope. A job is a `batch`
(pages you name), a `flow` (steps in one browser) or a `crawl` (a site
read along its links).

```json
{ "type": "batch",
  "urls": ["https://example.org/listing?page=1", "https://example.org/listing?page=2"],
  "defaults": { "level": 3, "include": ["dom"], "behavior": { "scroll_depth": 0.3, "dwell_ms": 3000 } } }
```

Every item ends with a level: its own or the batch's `defaults.level`;
one that has neither refuses the job (`level_required`), and a `null` is no
level but a refusal of its own (`validation_failed`). Items of one
batch may differ in level. A job keeps its items until they run, so it
refuses a caller's `Cookie` or `Authorization` header (`header_denied`), in
`defaults` too where every item has headers of its own.

A job is accepted whole or not at all: one item the API would refuse as a
fetch refuses the job, and nothing is stored. `item` in the problem says
which, counted from 0, the `urls` before the `items`; `step` says which step
of a flow; and `field` names the member. One that cannot be read (a wrong
type, a name the API does not know, a null) is named where it was written:
`items[1].timeout_ms`, `defaults.level`, `actions[2].selector`. A value of a
batch's item that was read and is refused, such as a `timeout_ms` out of
range, is named by the member alone (`timeout_ms`), wherever it was written.
A member given twice is refused, never the last one taken.

`GET /v1/jobs?limit=50` returns the key's own jobs, newest first, at most
200 a page; pass `next_cursor` as `cursor` for the page after, until it is
null. Jobs accepted meanwhile do not shift the pages: read the list from
the start again for them. A job's place is the moment it was asked for, so
one that took long to be accepted appears below the ones asked for since. A job is listed as `GET /v1/jobs/{id}` shows it, without the
deliveries of its webhook. The list is the key's own even for a key with the
`admin` scope. The operator sees every key's jobs at the command line:

```bash
kage job list                              # every key's jobs, newest first
kage job list --key <key id> --limit 20    # one key's
kage job list --json                       # one document, with next_cursor for --cursor
```

It prints what a job is, whose, its state, how many of its items are over
and what it waits for; no page's address and no webhook. It only reads and
may run next to the server.

A job is its key's: another key reads `404 job_not_found`. A key with the
`admin` scope beside `jobs` is an operator's and reads and cancels any
key's job; each such read (`job.show`, `job.items`) and every cancel
(`job.cancel`, the owner's own too) is on the audit trail with the
caller's key and the job's as `owner_key`. Send an `Idempotency-Key` header with every submission you might
repeat: the same request under the same key within a day is answered
`200` with the job it made the first time (`Idempotency-Replayed: true`),
so a client that lost the answer does not start the batch twice.

### What a batch costs

Per site a batch has **one visitor**: one persona reads the site's pages
in the order given, in sittings, with a person's pauses, and comes back
after its breaks and its nights. Another persona takes over only when that
one is blocked there, reaches its daily cap or is gone. The site sees one
household reading. That is slow on purpose:

| Batch, one site, `human` pacing | Takes | Addresses the site sees |
|---|---|---|
| 50 pages, one visitor (the default) | about an hour (median 61 min) | 1 |
| 300 pages, one visitor | a working day (about 8 h): the daily cap of one persona | 1 |
| 50 pages, `"visitors": 3` | about 20 minutes | 3 to 4 |
| 200 pages, `"visitors": 3` | about an hour (median 61 min) | 3 |

(Simulated with the scheduler's own planner over 30 seeds, the last row
over 200; a batch that meets the night ends in the morning.)

Whatever the pace, `domain_rpm` caps the pages begun on a site within a
minute as Kage begins them. The site may see a request or two more inside
a sliding minute: between the start and the request a persona types the
address and loads the page, in a time of its own. The load test measured
it at the cap of 20 a minute (`just test-load`, 200 pages, 2026-12-23): at
Kage never more than 20 starts within 60 s, and 21 in a row took 60.0 s or
more; at the site up to 22 arrivals within 60 s, and 21 in a row took
58.8 s or more. A page arrived 0.2 s after its start in the median and
2.7 s after it at most. That was in a container of 6 CPUs on a machine of
32 that built other things at the same time; a slower machine spreads the
arrivals more, and an earlier run saw 21 within 57.3 s. A site that must
not see more than 20 needs a profile with a lower `domain_rpm`.

`visitors` is the way to trade stealth for time: up to the
`domain_concurrency` of the pacing in force for the site (3 under
`human`), refused beyond it and never reduced, and refused at level 0,
which has no persona. In a session no more than 1 is taken: a session is one
persona. Sites of one batch are
independent and are read side by side, each by its own visitor. A faster
`pacing` does the rest where the policy does not lock it. Every page
counts against the key's daily page budget when it is begun.

### When you ask for more than a day's reading

A person who spends a whole working day on one site reads some 300 pages
of it, in sittings, with breaks, from one address. That is what one
persona does under `human`. More than that from one address looks like a
bot, however well each page is read.

How much you ask for is your decision, and Kage fetches it. It tells you
when a site is asked for more than its visitors read there in a day at
their daily caps: the answer to the fetch or the job carries
`advisories`.

```json
{
  "id": "0198c2f0-4e1b-7a52-9c0e-3d2b1a09f8e7",
  "type": "batch",
  "state": "queued",
  "advisories": [
    {
      "code": "volume_over_a_day",
      "detail": "1 site(s) are asked for more pages than the visitors in force read there in a day at their daily caps: up to 3 days of it. …",
      "sites_total": 1,
      "sites": [
        {
          "site": "shop.example.org",
          "pages": 900,
          "read_today": 0,
          "waiting": 0,
          "visitors": 1,
          "pages_per_visitor_per_day": 300,
          "days": 3,
          "changed_by": ["visitors", "pacing"],
          "ends_first": null
        }
      ]
    }
  ]
}
```

(The job's other members are left out.) 900 pages are three days of one
visitor's reading. What happens, and what you can do:

- **Leave it.** The batch runs. A persona that has read its day's pages
  of the site reads nothing more there until its own midnight; another
  persona reads on meanwhile, from an address of its own, where one is
  free. With none free the rest waits. Under `egress.mode: direct` every
  persona has the host's one address.
- **Ask for more `visitors`** (`changed_by` has `visitors` while the site
  takes more, never under `direct`). Three visitors read 900 pages in a
  day, and the site sees three addresses or more.
- **Send a custom `pacing`** with a higher
  `daily_cap_per_persona_per_domain`. Then one address reads more than a
  person does, and a site that counts will see it.
- **Ask for less**, or spread it over days yourself.

It measures the cap in force and nothing else: under `fast` (5000 pages
a persona and day) the first advisory comes at the 5001st page, and a
custom cap of 100 000 is told nothing below that. Whether a pacing reads
like a person is yours to judge.

`read_today` counts your key's requests there that counted against a cap
since midnight UTC: each attempt a persona made, a flow's once per site;
a page that was refused before any attempt is not one. `waiting` counts
your key's pages there that are not read yet: the items of its open jobs
(a flow once, a crawl what it may still ask for) and its fetches under
way. So jobs and single fetches add up to an advisory too. Both are your
key's alone; `read_today` is kept in memory and starts at 0 after a
restart. Pages under several pacings are over a day only when no order of
reading fits them in one. Level 0 has no visitors and no advisory. A job
keeps what it was told, in `GET /v1/jobs/{id}` and in its webhook; a
fetch's is in its own answer only.

**When the job ends first.** A job's items not read by its deadline
(`jobs.max_age`, seven days after it was accepted) fail `expired`. When
the caps alone leave pages unread by then, `ends_first` says so:

```json
"ends_first": { "by": "deadline", "at": "2026-12-27T19:53:57Z", "unread": 600 }
```

`unread` is the fewest pages that are left whatever the order: 3000
pages at 300 a day are not read in the eight days of a persona that a
week can touch. The whole rule is in the spec, §16.7.

### A batch in a session

A job-level `session_id` pins every item to an open session's persona
(the `sessions` scope and a fetch's session rules apply). The job counts
as use of the session while it is worked; a job that is `paused` does
not.
In a session the advisory counts what the session's persona read for your
key since its own midnight, and what waits in the session, against that
one persona's cap.

A session ends `sessions.max_lifetime` (six hours) after it was opened,
or `sessions.idle_ttl` (ten minutes) after it was last used, or when its
persona is retired. A fetch uses its session until the page is done, also
when it goes on as a job or its client has hung up, and the idle time begins
at its end; a page under way as the session ends is still read. When the
session of a job ends, the job's items left then fail `session_not_found`,
one that waits for its turn among them. A session opened again under
the same id is another one: the job does not go on in it. A persona at its cap
waits for its own midnight, `paused`, so a session batch past its
persona's day waits longer than `idle_ttl` and its session ends
meanwhile. When the
caps alone leave pages unread before `max_lifetime` ends the session,
`ends_first` has `"by": "session"`. A page more than a persona's day is a
job for the pool, not for a session.

### A job that waits

An item that cannot be attempted now is not failed. When the site is
paused by its breaker (`domain_paused`) or by its own server errors in a
row (`server_errors`, at any level), the visitor sleeps, the bandwidth term is used up,
the key's daily page budget is spent, no persona is ready because every
proxy is in backoff (`no_persona`, asked again every minute until the
proxies return, F107), or at level 0 the site's plain exit
cannot carry traffic (`plain_exit_unavailable`), the item goes back into
the queue, and a job whose every remaining item waits is `paused`:

```json
{ "state": "paused", "paused": { "reason": "domain_paused", "until": "2026-10-12T06:40:00Z" },
  "items": { "total": 50, "succeeded": 31, "failed": 0, "cancelled": 0, "pending": 19 } }
```

It is taken up again by itself at that time. A page whose retry may not
have the site's visitor (it failed on that persona, and the site allows
one visitor at a time) waits by itself for that visit to end, which the
site's other pages of the job make longer: they go on to the visitor
meanwhile, and the retry is asked again early when a page of the site
(in a crawl, of the retry's own place) says the visit may be over: a
persona that did not try the retry read it successfully, or one that
tried it was blocked on it or failed at its proxy, in the attempts that
page made since it was last sent (F240). A failed proxy says so for the
job's other sites and places too. A page that stopped at a
redirect to a site its persona scouts (`redirect_scout`) waits by itself
in the same way. A page is counted against the key's daily budget once,
when it is first sent: its retry goes on while the budget is spent. A job waits at most
`jobs.max_age` (7 days) from its acceptance (`deadline`); past it the
items left fail with `expired: <reason>`, each with what it waited for
itself, and the job ends `partial`, or `failed` when no item succeeded. A
job that is queued behind `jobs.max_running` or paused at its deadline ends
then too, whatever the running jobs do. A crawl that still had pages to
read then ends `failed` when no page of it succeeded, else `partial`, and
its `error` says `expired: waiting`.

A job whose worker is lost (the server was killed, or the worker itself failed
inside Kage) is taken up again once `jobs.lease` (1 min) is over, and the
pages that were under way are asked for again. One that loses five workers in
a row, with none of its items ended in between, is ended (F434): what is left
of it fails with `worker_lost`, the job's `error` says the same, and it is
`failed`, or `partial` when some items had succeeded (`succeeded` when only
the end of an item that was read had not been written). Its webhook goes out
as usual. The log has a warning each time a job is taken up that lost its
worker and has ended no item since, and at the end an error with the job's id
and the number of them. A stop or a wait is no lost worker, but nobody can
tell whose doing a loss was: a server killed five times before one long page
is read counts as well, and so does a database that was away when the job was
to be given back, or whose answer to the claim of a job was lost. A server
that loses its lock on the database stops, and counts one for every job it was
working. The count is the job's and any item that ends sets it back to 0, so
in a large batch a page that takes the server down can cost about as many
restarts as other items still end. The warning names the job each time: cancel
it (`POST /v1/jobs/{id}/cancel`) rather than wait for the end. A job that is
cancelled or past its deadline ends as that instead, unless that costs five
more workers. A page whose fetch fails inside Kage costs no worker: its item
ends `failed` with `internal`, and the job goes on (F456).

A killed server loses all the jobs it was working. So that the one that takes
it down does not end those beside it, a job that lost four workers in a row is
worked first and apart from every other that lost one since an item of it
ended (F449); jobs that lost none run as always. The others keep their state
(`running`, say) and stand still until an item of that job has ended, or until
all it has left waits (for a paused site, a persona's pace or its night): it
is given back then, and they go on. Only a wait whose end nobody knows, for a
place at a site or a free tab that other jobs' pages have, is waited out. The
log warns once when jobs wait so, with the job they wait for (`job`) and how
many they are (`waiting`). One case is left: a job that has lost no worker
yet, or whose item just ended, and that takes the server down while one with
four lost workers is worked beside it ends that one too.

Look in the log for what ended the server, or for a `panicked at`, before the
first of these warnings, and report a panic. To run such a job again, submit
what is left of it as a new job, with another `Idempotency-Key`: the old key
still names the job that ended. Leave out the pages the old one has
(`GET /v1/jobs/{id}/items`), and look at what a flow may have done on the site
before it runs a second time.

A job this version cannot read (a later version wrote it, or its row was
changed by hand) is left alone, and the other jobs go on. The log has an error,
`a job cannot be read`, with its id (`job`) and the column, once every
`jobs.lease` until the row is repaired; until then the job neither runs nor
ends (F466).

`POST /v1/jobs/{id}/cancel` ends it earlier: what waits is cancelled at
once, the page that is being fetched is finished, and nothing more is
begun. That holds for a job that is queued behind `jobs.max_running` or
paused too: it is ended within a moment, whatever the running jobs do. Only
a job that is `paused` for `error` (a failure inside Kage) ends at its next
try, half a minute after the failure.
An item that waited with a request (its site paused, its visitor away) ends
that request with it: `GET /v1/results/{id}` answers `200` with
`provider_error` and the item's reason (`cancelled`, `expired: …`,
`interrupted`, `worker_lost`), never `202` for a request nothing runs for
(F109). In rare cases the two differ: when the database cut the item's write
after the request had ended (`expired: …`) and the job was cancelled before it
was taken up again, the item is `cancelled`. The item says how the job ended,
the result what ended the request first (F418).

A `POST /v1/fetch` that was answered `500 internal` has ended as well: its
`request_id` answers `200` with `provider_error` and `internal`, with the
attempts that were made (F606). If the database was away it answers `202`
until that is written, a moment after the database is back.

### Flows

A flow is a script of steps in one browser, by one persona:

```json
{ "type": "flow",
  "level": 3,
  "actions": [
    { "action": "goto", "url": "https://example.org/" },
    { "action": "type", "selector": "input[name=q]", "text": "lamp" },
    { "action": "press", "key": "Enter" },
    { "action": "wait_for", "selector": "#results" },
    { "action": "extract", "include": ["dom", "extract"] } ] }
```

- It names `level` 2 or 3: a flow is a browser. At level 2 it takes no
  `behavior` and rests the hand while it dwells.
- It starts with a `goto`. Every `goto` is checked by the SSRF guard when
  the job is accepted, and every page the flow visited is checked again
  afterwards; one refused address and nothing of the flow is kept.
- Every `goto` meets the policy of its own site, as a fetch of that
  address would: a site's `min_level` above the flow's level refuses the
  job (`level_below_policy`, naming the `step`), and the site's breaker, pacing
  and hours hold the flow as they hold a fetch there. The persona is one every
  site of the flow may have (F101).
- It is always paced: the persona stays on every page it arrives on
  (around `behavior.dwell_ms` when given, its own dwell of about 6 s
  otherwise, never below the policy's `min_dwell`) and pauses before every
  action. Nothing turns that off. Budget for it: `timeout_ms` is the
  whole flow's (3 minutes unless said, at most 5), and a flow with ten
  page loads at the persona's own dwell needs more than a minute for the
  dwells alone. `behavior.dwell_ms` in the result of the last item is what it
  dwelt on all of them together, and each step's `paced_ms` what it took
  before the step.
- Steps are done by the persona's own mouse and keyboard. `human: false`
  (the browser's driver, which a page can tell apart) is refused with
  `driver_input_denied` unless the policy of the site whose page the step
  acts on (the site of the last `goto` before it) says
  `driver_input: true`. Say so only for a site that does not look.
- A step waits, for as long as its `timeout_ms` (30 s unless said), until its
  element shows and nothing lies over it, and then fails without pressing
  anything: `#go is covered by <div#banner>` wants a `click` that closes the
  banner first; `#go is in the page but not shown` wants the step that opens
  the menu or the tab it is in, or another selector (often the first of two
  elements the selector matches is the hidden one); `#go lies out of sight to
  the left` (or right) wants the page's own arrow or menu button (F526, F527);
  `a window or a question of the browser's own lies over #go` is of something
  Chrome opened that the persona could not close, such as "Save card?": use an
  element further down the page, or a new flow (F636);
  `#go did not stay where it was` is of an element that runs across the page
  faster than a hand follows it: use one that stands still, or the address it
  leads to (F700);
  `#go is disabled` wants what the page asks for first, a field or a box
  that is not filled in (F545); `the page showed nothing within … ms` is of
  a `press` on a page that is still blank, as one whose stylesheet has not
  come: give the step a longer `timeout_ms` (F555); `#go takes no text` is of a `type` into
  something that is no field, or one that is only to be read (F529). A `type`
  replaces what the field holds: the hand clicks it, presses Ctrl+A, or
  Cmd+A for a Firefox persona with a Mac, and types;
  an empty `text` empties the field. A page that keeps that for itself fails
  the step, which has typed nothing then. To add to a text, send the whole of
  it. The field is the whole editor, also where the selector names one line
  of it (F672). A date or
  a time is typed in the order of the persona's country, without the signs
  between (`24122026` in Germany, `12242026` in the United States; `0915`, or
  `0915a` where the clock has twelve hours; F544). A `select` takes one option by its value,
  also of a list where several can be chosen; one that is disabled or hidden
  fails the step, and so does a list that has another option afterwards
  (F528). One of hundreds takes a few seconds, wherever it is. Only where it
  is far from both ends of the list, and the persona's keyboard cannot type
  how it or one near it begins, or many begin alike, may the step need a
  longer `timeout_ms` (F698).
- A wall met on the way is booked to the site that showed it (the persona
  cools down there, that site's breaker counts it) and retried by another
  persona from the first step, unless the flow had acted by then (below); a
  step that fails otherwise (a selector that is not there, an assertion) ends
  the flow and is not tried again. So is a later site's timeout or server
  error: that site's own pause holds the next flow that goes there (F162). A
  fetch redirected to another site's wall is booked the same way (F187).
- A flow in a session is not run again by itself, whatever ends it and
  whatever `max_retries` says: a wall, a timeout, a browser that ended. No
  other persona may run it, and whether to send it again is yours to say. It
  ends with the reason that stopped it (`browser_ended`, say), and not with
  `flow_acted` where it had clicked or typed: look at its steps before you send
  it again, and what a step that was cut short sent may have arrived. After
  `interrupted` (the server stopped) the steps say nothing: look at the site.
  One whose server was killed is taken up after the restart as any flow is
  ([fetching.md](fetching.md#stopping-the-server)).
- A flow whose tab closed before it was done ends `tab_closed` and is not
  tried again: in Firefox a page can close the tab itself (F336).
- A flow that has clicked, typed, pressed a key or selected is never run
  again by itself (D63). Whatever stops it after that ends it: a wall, a
  timeout, a browser that ended (`browser_ended`), a server that went away.
  Where a flow that only reads would have been tried again, the result says
  `flow_acted` beside the outcome that stopped it, and its attempt says why.
  What it sent may have arrived: look at the site, or at what the steps
  captured, before you send the job again. Chrome itself may send a form again
  at once where a site closes the connection without an answer: the site then
  gets it more than once in one attempt of Kage's (F611). A flow that only
  opened, scrolled or read pages is repeated as a page is, outside a session.
- An attempt with `flow_not_permitted` sent no click: before the first one
  Kage writes down that the flow acts, and the write did not come through in
  10 s, or in what the step had left of its `timeout_ms`: an element that shows
  only as that ends leaves too little. Look at the database, not at the site,
  or give the step more time. The flow is tried again, outside a session.
- A flow that captured more than Kage reads of it (128 MiB, "What a fetch
  costs, and what a request may shorten") ends `answer_too_large` and is
  not tried again. All its items end with that reason and a `step.ok` of
  null: the steps up to there were done, the site has what they sent, and
  Kage does not know which was the last (F304).
- A question of the page's own in a window of the browser's is answered for
  the flow: `confirm` with no, `prompt` with nothing, and an `alert` is
  closed. No step answers it otherwise (F548).
- `human` is for the steps a person does with the mouse and the keys
  (`click`, `hover`, `type`, `press`, `scroll`, `select`, `back`); `goto`
  and the steps that only read (`wait_for`, `assert`, `extract`,
  `screenshot`, `pdf`) take none (jobs-09).
- `scroll` goes down or up to its `depth`, 0 being the top, by hand at a
  reader's pace either way: a long page may need a longer `timeout_ms`, and a
  step whose time ends first is `ok` where it got to. An app whose page
  stands still and scrolls in a box is scrolled in that box.
- `press` takes the keys a page hears. The keys the browser takes for
  itself are refused with `validation_failed`, which names the step: `F1`,
  `F3`, `F6`, `F7`, `F10`, `F11`, `F12` and `ContextMenu`, whatever is
  held with them, `Alt` with nothing after it, and `Tab` with `Control`.
- A `Tab` that leaves the page (past its last field) fails its step with
  `` `Tab` left the page ``, in a `press` and inside the text of a `type`:
  nothing after it is typed. The page may have fewer fields than the text
  has tabs.
- After a click that leads to a slow page, wait for something on that page
  with a `wait_for` of a `selector`: it waits as long as its step has
  (`timeout_ms`, 30 s by default). An `assert`, an `extract`, a `screenshot`, a
  `pdf` and the flow's final page wait 10 s at most, counted from the click,
  for a page that does not answer, and then report the `timeout` of its
  address (F687).
- An `extract`, a `screenshot`, a `pdf` and the final page are taken once the
  page a step led to has loaded, at most 4 s after it came: a page that never
  finishes loading costs a flow that long, once. A `wait_for` of a `selector`
  or a `url` says that the page is ready, and nothing waits for its load after
  it (F732). The last 4 s of a step's time are kept for the capture itself, so
  an `extract`, a `screenshot` or a `pdf` with a `timeout_ms` of 4 s or less
  does not wait for the load: put a `wait_for` before it. A `screenshot` with a
  short `timeout_ms` fails where a stylesheet of the page does not come in that
  time.
- Before a `back` that follows a click to a slow page, wait for that page with
  a `wait_for`. A `back` sooner goes to the page before the one the tab still
  shows. Where there is none the step fails, with `there is no page to go back
  to` or with `the tab did not go back` where the click's page came meanwhile.
  Where that page could not be loaded, the step fails with `navigation_failed`
  and its address (F734).
- Before a `scroll` that is meant for the page a click leads to, wait for that
  page with a `wait_for` as well: in Firefox a `scroll` sooner scrolls the page
  the tab still shows, and is `ok` (F737).
- Give a `click` in Chrome a `timeout_ms` of 5 s at least, and more where the
  page has to scroll to the element: the hand takes a person's time to get
  there. In a new browser on a machine with one CPU for each browser, the first
  click took up to 2.6 s until its button was up.
- A click that leads to an address the browser cannot load (an error answer
  with no content or that names a file, a connection closed without an answer)
  fails its step with `navigation_failed` in both engines, and the flow ends
  there: no later step runs (F102, F731, F735). The job is `partial` then, and
  its `final` item still has the `final_url`, and the `status` where one came: a
  `404` there is a page that is gone, no `status` a site that did not answer.
  Where a flow may well end so, put what it is to read before that click, and
  judge its end by the `status` of the `final` item, not by the failed step
  alone. An error answer that has a page of its own is a page like any other,
  and the click is `ok`.
  Where the address answers only once the click is over, the click is `ok` and
  the step that meets that end fails so, at once (F737). An `extract`, a
  `screenshot` or a `pdf` there is `ok`, and its capture has the `error`.
- An `assert` looks at the page as it is. After a `select` whose page goes on
  by itself put a `wait_for` of something on the next page before it.
- A `wait_for` of `network_idle` is done once no request of the page ran
  for half a second, counted from the start of the step. A request the site
  leaves unanswered (a long poll) or answers without an end (a stream) keeps
  it waiting until the step's time is up, and the step fails: wait for a
  `selector` there. In Chrome an answer with `Cache-Control: no-store` to a
  `fetch` counts for five seconds at most: where such an answer is slow, wait
  for a `selector` too.
- A `wait_for` of `ms` is done only when all of it was waited: one longer
  than its step's `timeout_ms`, or than what is left of the flow's
  `timeout_ms`, fails the step at once (jobs-11).
- Choose an option with `select`, not with a click and `press` steps. A
  window the page opens between two of those steps closes the open list, and
  the next key goes to the closed one: every step is `ok`, and the option is
  not chosen. A `select` sees that the option is the one asked for, or fails.
- Kage cannot see which field has the keys inside a closed shadow root. In a
  Firefox persona, where the page opens a window during a `type` there and
  moves its focus to another field meanwhile, the rest of the text goes into
  that field, and the step is `ok`. Elsewhere such a step fails.
- A cancel stops a flow at the step under way: Kage hangs up on the
  sidecar, which finishes that step and begins no other. Its items are
  `cancelled`, the steps it ran are not reported, and the job is
  `cancelled` (F175).
- The items of the job are the steps, each with `step.ok`,
  `step.duration_ms`, `step.paced_ms` and `step.opened_tabs`; an `extract`,
  `screenshot` or `pdf` step names a result of its own; the last item is the
  page the flow ended on, always the flow's own page. Its PDF may be
  missing though the flow succeeded (a page that keeps the print shortcut
  from the browser, a print that took too long; firefox personas): the
  `artifacts` of that result have no `pdf`, `missing` lists it and
  `capture_notes` says why. A `pdf` step that could not print fails.
- A tab the flow's page opens (a link with `target=_blank`) is the flow's
  (F184): the step during which the browser reported it names its address in
  `opened_tabs`, no later step acts on it (the persona's hand and keys stay
  on the flow's page, and a step whose input could not reach it fails),
  nothing of it is captured, and it is closed when the flow ends. The flow
  goes back to its page 0.7 to 2 s after the tab opened, which counts in that
  step's `duration_ms`. An address of more
  than 8192 characters without its fragment is told of in words, with its
  origin at their end where it is an `http` or `https` one that leaves room
  for it (`an address of more than 8192
  characters at https://ads.example`). To read
  what such a link points to, `goto` its address.
- A click on a link to an app (`tel:`, `zoommtg:`) is `ok`, and in a Chrome
  persona it is as a rule the last thing a flow does by hand: the browser asks
  over the page whether to open the app, and no later click, key or scroll
  reaches the tab, also after a `goto` (F413). A link in a frame of the page
  does the same (F474). The next such step fails, but for a few of which the
  page cannot tell, with `the page got none of this step's input: …`. The
  steps that only read still work, and so do `goto`, and `type` and `select`
  with `human: false`. Put such a click last, read the link's address in place
  of clicking it, or do what comes after it in a flow of its own, which gets a
  fresh tab. In a Firefox persona nothing opens for such a link. A click on a
  `mailto:` link fails there with `a window of the browser's stays in front of
  the flow's page` and ends the flow: read its address instead.

### Crawls

A crawl reads a site from its seeds along its links. It needs the `crawl`
scope besides `jobs`.

```json
{ "type": "crawl",
  "seeds": ["https://example.org/"],
  "deny": ["/login", "\\?sort="],
  "max_depth": 3,
  "max_pages": 50,
  "defaults": { "level": 3, "include": ["dom", "headers"] } }
```

| Field | Default | |
|---|---|---|
| `seeds` | | 1 to 100 addresses. A seed is read whatever `allow` says. |
| `allow`, `deny` | none | Regular expressions on the normalized address, at most 32 each and at most 512 bytes a pattern; a refusal names the pattern's place as `item`, or the 32 as `maximum`. `deny` wins; a seed it matches refuses the job, and a page that redirects to an address it matches fails with `redirect_denied` and is not kept. Sitemaps are held to it too. |
| `max_depth` | 3 | Links from a seed, by the shortest way the crawl finds; at most 32; 0 reads the seeds only. |
| `max_pages` | 100 | Pages asked of the sites, a failed one included; at most `jobs.max_items`. |
| `same_site_only` | true | A site is a registrable domain: `shop.example.org` and `www.example.org` are one. A page that a redirect took to another site is kept, but the crawl does not go on from it: its `links.found` is 0 and nothing counts as skipped. |
| `use_sitemaps` | false | See below: a sitemap request is a tell. |
| `sitemaps` | none | Sitemaps to read first, with or without `use_sitemaps`: addresses on the sites of the seeds, at most `crawl.max_sitemaps` (10) of one site. Refused as a seed is (`ssrf_denied`, `invalid_url`, a match of `deny`), with its place as `item`. |
| `defaults` | | What every page is fetched with: `level` (required), `include`, `pacing`, `behavior`, `persona`, … Not `url`, `session_id`, `method`, `body`, `request_kind`. At level 0 every page is typed, its links are read from the markup of an HTML page (a JSON, XML or plain-text answer gives none, at any level, typed or not: an answer of no type is HTML only when it begins as HTML does), and sitemaps are asked for by the plain client from the site's plain exit. |
| `visitors` | 1 | Personas that read one site at a time; at most the `domain_concurrency` of the pacing in force, refused beyond, and refused at level 0. No more than 1 with a `session_id`. |
| `session_id` | | An open session: its persona reads every page. |

**It reads like a reader, and takes a reader's time.** The first page is
typed. After that the persona follows a link in the text of the page it
has open, goes back up to three pages for one when the open page has none
left (as a reader goes back to a listing for the next article), takes a
link of the menu when the text within reach is exhausted, and types an
address only when its tab leads nowhere new. In a browser every page is scrolled and dwelt
on like any other and the persona rests before the next one. A crawl
therefore costs what a batch of as many pages of one site costs (see
"What a batch costs"), says so when `max_pages` is more than a day's
reading ("When you ask for more than a day's reading"), and goes on in the
morning when it meets its visitor's night: it is `paused` meanwhile, with
the reason and the time. A faster `pacing` in `defaults` and more `visitors` buy time with stealth,
as in a batch. A crawl has no breadth-first mode: on a shop or a blog that
order types four addresses of five, each arriving from nowhere, which no
reader does.

**The headers of `defaults` go to the origins of the seeds.** At level 0
and 1 a page of any other origin that a link or a sitemap names is asked
for with only the headers a redirect to another origin takes along. A crawl
follows the rule of its own level, ten names without `Referer` at level 0
and nine with it at level 1 (F306, F307): `Accept`, `Cache-Control`,
`Content-Language`, `Content-Type`, `DNT`, `Pragma`, `Range` and
`X-Requested-With`; at level 0 also `User-Agent` and `Accept-Language`, at
level 1 also the `Referer`. Every other name stays behind, `X-Api-Key`
among them. `http` and `https` of one host, a host and its `www.`, and two
ports are different origins. Name the final address as the seed: where
`http://example.org/` leads to `https://www.example.org/`, the pages linked
from there are of another origin than the seed. Where several origins may
have the headers, name a seed on each. A redirect to another origin takes
along only the headers above too, even where it leads to another seed's
origin. A `Referer` among them is sent at level 1 in place of the page that
holds the link, and `reached` says `typed` then. What a crawl asks for by
itself, a sitemap, has none of the headers. A batch is different: you name
each of its addresses,
and each item has `defaults.headers` unless it has `headers` of its own,
which take their place whole.

**What a job shows.** A crawl has no items when it is accepted; one is
added for every page it asks for, in that order, so `items.total` grows
to at most `max_pages`. The job's `crawl` counts what it discovered,
fetched, failed and skipped by reason (`off_site`, `too_deep`, `denied`,
`not_allowed`, `not_a_page`, `hidden`, `already_read`, `ssrf_denied`,
and `invalid_url` for an address longer than a request
may name, which costs no page of `max_pages`, F139; at levels 2 and 3 such a
link is left out before it is counted),
its duplicates, how its pages were reached, and `ended`: `completed`
(nothing inside its scope is left), `max_pages`, `cancelled`, `expired` or
`failed` (it could not go on, and the job's `error` says why, F502), and null
until the job has ended (F419).
An item's `crawl` says the page's depth, where its link was first seen,
how it was reached (`typed`, `click`, `back_click`, or `referer` on the
http path), its content hash, and what it repeats:

```json
{ "seq": 7, "state": "succeeded", "url": "https://example.org/articles/b?utm_source=feed",
  "crawl": { "depth": 2, "found_by": "link", "found_on": "https://example.org/articles",
             "reached": "click", "backs": 0,
             "content_hash": "9f2c…", "duplicate_of": null,
             "near_duplicate_of": { "url": "https://example.org/articles/b-print", "bits": 4 },
             "links": { "found": 12, "new": 3 },
             "scroll": { "patience_ms": 41200, "reached": 0.62, "ended_by": "depth" } } }
```

- A page that says word for word what an earlier one says is a duplicate
  (`duplicate_of`); it is fetched and stored, and its own links are not
  followed, they are the original's. A page that says nearly the same
  (`near_duplicate_of`, at most 6 of 64 bits apart) is flagged and read on
  from. What is compared is the text without what the site repeats on
  every page.
- A page is one address however it is spelled: tracking parameters, the
  order of the query and the fragment do not make a second one, and the
  end of a redirect is not asked for again under its own address. `www.`
  and `http`/`https` are not folded.
- A page the site answers with an error status (a `404`) is an item that
  succeeded as a fetch, with the status in its result, and is counted as
  `failed` by the crawl: nothing is taken from what an error page links
  to.
- A page whose document could not be read is counted as `failed` too, and its
  item succeeded: `missing` of its result names `extract` with the reason, and
  its `crawl.links` is null, where a page without links has `found: 0`. With
  `results=false` only the null says it. Fetch the page again by itself if you
  need its links.
- A page reached by a click is asked for under the address the page it
  was clicked on gives, so an item's `url` may carry another campaign tag
  than the address the crawl first met.
- A cancel finishes the page that is being read and asks for no other;
  a page a worker that died left `running` ends `cancelled` with it
  (F157).
- A page the crawl began that waits for its site or its visitor (a
  paused site, the daily cap) is counted as `waiting`, not `fetching`, and
  in `pages` once it is asked for again (F139).

**Links nobody can see are not followed.** In a browser the crawl takes
only links a reader can see: rendered, with a box, on the page, not
transparent. The others are counted as `hidden` and never asked for; a
link that only a script would find is the oldest trap there is. At level
0 and 1 nothing is rendered, so only what the markup itself hides is
known (`hidden`, an inline `display: none` or `visibility: hidden`); a
link hidden by a stylesheet or moved off the page is followed there. Crawl
a site that sets traps at level 2 or 3.

**A sitemap request is a tell.** No reader opens `/sitemap.xml`. With
`use_sitemaps` Kage asks for it anyway, so it is not the site's reader
that does: another persona (a scout) reads the sitemaps first, in its own
browser, from its own address, and never reads a page for the crawl. The
site still sees that somebody asked. Use it when the pages you need are
linked from nowhere, not as a habit.

- A scout is a Firefox persona when one is free: Chrome saves a gzipped
  sitemap (`.xml.gz`) as a file and shows nothing of it, and such a file
  is then `sitemap_unreadable`. Keep a Firefox persona in the mix if you
  rely on gzipped sitemaps.
- A file is read up to `http.max_body_bytes` (10 MB). A longer one is cut
  there and is `sitemap_unreadable`, or `read` with the addresses before the
  cut where it can still be read. Name smaller files in `sitemaps` where the
  site has them, or raise the limit.
- With a single usable persona nothing is asked (`no_scout`): the reader
  never fetches a sitemap.
- At level 0 the plain client asks for the sitemaps from the site's plain
  exit, and they are read from what it got, gzipped ones too (until F99
  every one was `sitemap_unreadable`).
- What a sitemap names are places to start from, inside `allow`, `deny`,
  `same_site_only` and `max_pages`; `lastmod` is shown and orders nothing.
  At most `crawl.max_sitemaps` (10) files per site; up to 1000 further
  ones are listed as `not_read`, `/sitemap.xml` too when the files named in
  `sitemaps` take every place. A file is listed and asked for without the
  `#fragment` it was named with, and once. One whose address is longer than 8192
  bytes is not listed.
- `deny` holds for sitemaps as for pages: neither `/sitemap.xml` nor a file
  an index names is asked for or listed where a pattern matches it, and one
  that redirects to such an address is `failed`. The plain client of level
  0 does not follow that redirect; a browser does, and the file is dropped.
- A sitemap's name is checked like a page's just before it is asked for: one
  the guard refuses is `failed`.
- `/sitemap.xml` is the one place Kage looks by itself, and what an index
  there names. Where a site keeps its sitemap elsewhere, name the file in
  `sitemaps`; the same scout reads it, before `/sitemap.xml`, and it counts
  toward `crawl.max_sitemaps`.
- A scout the site turned away is not waited for: the files it could not
  ask for are `no_scout`, and the crawl reads on.

A crawl's `defaults` take `include: ["extract"]` and `cache_ttl_s` (its
pages then fill the cache for later fetches) like a fetch.

**Limits an operator sets** (`crawl` in `kage.yaml`): `default_max_depth`,
`default_max_pages`, `max_seeds`, `max_frontier` (addresses a crawl keeps,
50 000; what it finds beyond is counted as `dropped`), `back_limit`,
`near_duplicate_bits`, `max_sitemaps`, `max_sitemap_urls` and
`skipped_extensions` (endings that are files, not pages).

### Webhooks

A job may name a receiver for its events:

```json
"webhook": { "url": "https://hooks.example.org/kage", "secret": "<16 to 256 bytes>", "progress_every": 10 }
```

**No job may have a webhook until you list its receiver.** Under
`egress.mode: proxies` a webhook is one of the few requests that leave from
this host's own address ([the whole list](proxies.md#what-leaves-from-the-hosts-own-address);
under `direct` every request does), and it goes only
where the operator said:

```yaml
webhooks:
  allowed_origins: ["https://hooks.example.org", "http://app:3000"]
  # Those of them on your own network: the compose network, the LAN, this host.
  private_origins: ["http://app:3000"]
```

With `progress_every` a `job.progress` is posted whenever that many more
items are over. A batch or a flow posts none for its last item; the job's end
event follows instead.

An origin is `scheme://host[:port]` and nothing else: no credentials, no
path. An entry that is not one is refused at load naming its place
(`webhooks.allowed_origins[1]`), never its text. A receiver that is
not listed is `422 webhook_origin_not_allowed`. A listed one must be a
public address unless it is also in `private_origins`; a private origin
is your own network by definition, so list there only what you run
yourself. Link-local and metadata addresses are refused whatever is
listed, and `kage config check` refuses a private origin that is not also
an allowed one.

What arrives: `POST` with a JSON body `{ "id", "type", "created_at",
"job" }`, where `job` is what `GET /v1/jobs/{id}` shows, but for
`webhook.deliveries`, which is empty here. The body names no
page and no persona: read the items with your key. Verify every delivery:

```js
const expected = 'sha256=' + crypto.createHmac('sha256', secret)
  .update(req.headers['x-kage-timestamp'] + '.' + rawBody).digest('hex');
const fresh = Math.abs(Date.now() / 1000 - Number(req.headers['x-kage-timestamp'])) <= 300;
const ok = fresh && crypto.timingSafeEqual(Buffer.from(expected), Buffer.from(req.headers['x-kage-signature']));
```

(Compare lengths first; `timingSafeEqual` throws on unequal ones.) Use the
body exactly as it arrived, before any JSON parser touched it.
`X-Kage-Delivery` is the event's id and is the same on every attempt:
drop a repeat. Answer `2xx` within 10 s; anything else is tried again
after 30 s, 2 min, 8 min, 32 min and 2 h 8 min (each moved by up to a
fifth), then given up. `Retry-After`, in seconds or as a date, is honoured up
to an hour; `410` ends the retries at once. A redirect is a failure and is never followed.
While a receiver fails, its other events wait behind the next probe: a
receiver that is down gets one request per step, not one per job. After an
event that was given up the next one is tried 30 s later, and after a `410` at
once. A receiver is the origin of its URL: an address that fails holds up the
other addresses there too. The job
shows one row per event (`webhook.deliveries`): its state, how many
attempts it took, and the status, the error and the time of the last one
(`last_status`, `last_error`, `last_attempt_at`; the error is `timeout`,
`connect`, `tls` for a handshake the receiver's TLS refused or a certificate
Kage refused (F208), `unresolved`, `address_denied` or `transport`; `internal`
is an attempt that failed inside Kage, which holds no other event up). An event
Kage itself cannot send fails at once and holds no other up:
`origin_not_allowed` where you took the receiver off the list since,
`secret_unreadable` after a change of the master key. Every attempt is kept in
the store (`webhook_attempts`), and
`kage_webhook_deliveries_total{event,result}` counts them.
Two errors say that the receiver was not asked: `origin_not_allowed`, its
origin is no longer in `webhooks.allowed_origins`, and `secret_unreadable`,
the master key is another than when the job was made.

### Retention and the purge

A finished job goes `jobs.retention_days` (14) after it ended, with its
items and their results; a result that is no job's goes with
`artifacts.retention_days`. Artifacts always go at that age, a job's too: a
job that took five days has lost its first documents five days before it
goes itself. The results still say what was read; `GET /v1/artifacts/{id}`
is `404` then, and `dom_html` and `raw_body` are null. If you collect a long
job's pages late, set `artifacts.retention_days` longer by the time your
jobs take (`jobs.max_age` at most). To delete what a key fetched before
that, for example on a deletion request:

```sh
curl -X POST -H "Authorization: Bearer $ADMIN" -H 'Content-Type: application/json' \
  -d '{"key_id":"<the key's id>"}' http://127.0.0.1:8080/v1/admin/purge
```

`before` (a time) limits it to what is older; without it everything to
this moment goes. Work that is under way is left: a request that has not
ended, and a job that has not, with every result it has by then. To delete
those too, cancel the key's open jobs first and purge once they have ended.
The answer counts the requests (a job's pages among them), jobs and
artifacts that went, and the call is on the audit log as
`admin.data.purge`. Nobody can read a deleted artifact from that moment; its
file goes with the first sweep (`artifacts.sweep_interval`, 1 h, and at
start) that finds it an hour old, so within about two hours.

## Sessions

A session pins requests to one persona, for a visit that has to be one
visitor's: a login wall that was passed, a cart, pages that depend on
earlier ones.

```bash
curl --silent http://127.0.0.1:8080/v1/sessions \
    --header "Authorization: Bearer ${KAGE_KEY}" \
    --header 'Content-Type: application/json' \
    --data '{"id": "proj-a-42", "persona": {"countries": ["DE"]}, "domain": "shop.example.org"}'
```

`201` is a new session, `200` one that was open under that id; without an
`id` the server makes one. Then name it in a fetch: `"session_id":
"proj-a-42"` (the key needs `sessions` and `fetch`). A session is a
persona's, so a fetch at level 0 cannot name one
(`422 session_needs_persona`).

- Only `POST /v1/sessions` opens a session. A fetch that names one that is
  not open is `404 session_not_found`: it ended (ten idle minutes, six
  hours in all, its persona was retired, or `egress.mode` was changed and
  its persona is of the other mode), and the persona behind a new one would
  be another visitor. Open it again and decide whether the visit
  can go on. A fetch that waits for its turn as the session's persona is
  retired gets the same `404`, and nothing was asked of the site, though the
  page counts for the key's daily budget; one that had asked the site by then
  keeps what it got.
- A session never moves. A fetch whose `persona` hints, or whose domain's
  policy, exclude the session's persona is `409 session_persona_conflict`
  with the `constraint` that failed; nothing is fetched. Drop the
  constraint or open another session. `egress.plain_exit` says that the
  site knows the persona's address as a plain exit of level 0
  ([proxies.md](proxies.md#plain-exits)): a session opened with the site's
  `domain` never has such a persona.
- Open a session for a site with its `domain`: the session records it,
  and while it is open its persona does not become the site's
  scout, which reads nothing of the site (`site.scout`), unless the site
  cannot do without a scout (level 0 leaves by the scout's proxy) and
  nobody else is left.
  It is then one the fewest keys hold (the key with the most sessions for
  the site is not counted: it gives one it has to itself, and where it
  puts its sessions does not move the draw; other keys can still raise the
  odds against one persona by opening sessions on all the others), and the
  session is `409 session_persona_conflict` there: open another. A session opened
  without a `domain` can find its persona made the scout at any time. When
  that happens while a fetch waits for its turn, the fetch is the same
  `409` and a job's item ends with the error
  `session_persona_conflict`; nothing was asked of the site, though the
  page counts for the key's daily budget.
- A key has at most `sessions.max_open_per_key` (100) sessions open; one
  more is `429 sessions_limited`. Naming an open one always works. End a
  session you are done with rather than let it idle out.
- `500 internal` to the opening of a session, or to its end, says that the
  database did not confirm it: either may have been done. Send the same
  request again. Under your own `id` that is `200` for a session that was
  opened and `201` for a new one, and an end is `404 session_not_found` where
  it had been done. A session opened without an `id`, which you were not told
  of, ends by itself after `sessions.idle_ttl`.
- A session's persona that is blocked is not replaced: the result is the
  block.
- Sessions are a key's own; another key's id is not found. The cookies are
  not: they are the persona's, stay with it when the session ends, and go
  along when it reads the site for another key.
- The fetches of one session run one after another, however many you send at
  once. The cookies of an answer that `timeout_ms` cut off are kept.

## What a consumer sees, and what it does not

A key without the `admin` scope sees the persona of a result as a handle
(`p_3f9a0c1d2b4e5f60`) with its engine, the system it claims and its
country. The handle is the same for that key every time and different for
every other key, so two consumers cannot tell that they were served by the
same persona. No response to such a key carries a persona's id, a proxy,
an address or an attempt's seed, and no problem document says what failed
inside (the log does, under the request's id).

The values of the cookies a site set are `[redacted]` in `headers` for
every key, with their names and attributes kept: the session a persona
holds with a site stays with the persona. `security.expose_set_cookie:
true` returns them, for a deployment whose only consumer is its operator.
It is read when Kage starts and decides what a result is stored with, so it
does not reach back: a result stored while it was off stays `[redacted]`,
also when the response cache answers with it, because Kage never kept the
values in it. One stored while it was on keeps them after it is off again,
until the result is deleted.

A result and its artifacts belong to the key that fetched them. Another
key gets `404`; a key with `admin` (and `fetch`) reads all of them, with
the persona's real id and the seeds.

## Admin

Every call below is written to the audit trail with the key, the action,
what it was done to and how it ended, a refusal for a missing scope
included; so is a refusal at `/metrics` (`admin.metrics.read`) and at
`/docs` (`admin.docs.read`), while a scrape that is let through is not.
An admin call that the key's own limits refuse (`429 rate_limited` or
`concurrency_limited`) is there too, `denied`, with the status, the code
and the `limit` in its details: what a leaked key tried is on the trail
even where the limiter stopped it.
A call goes on to its end when its caller hangs up or is answered `408
request_timeout`; the trail then says how it ended.
`GET /v1/admin/audit` reads it, newest first (`limit` up to 200,
`cursor` from `next_cursor`); what was done at the command line is in the
same trail with the actor `cli`. A command whose event cannot be written
(the store refuses it) shows what it did and ends non-zero saying so: a
script that reads the exit code learns that the trail misses it.

The trail is kept `server.audit_retention_days` days (400 unless set,
1 to 3650): the retention job, which runs at start and every
`artifacts.sweep_interval` (1 h), deletes older events, at most 10 000
rows a statement so that a large backlog never holds the trail's writes
for long (F227). Since the limiter's refusals are written too, a key that
keeps calling an admin route past its `requests_per_minute` adds a row (a
few hundred bytes) for every refusal; a deployment that must keep less,
or more, sets the key accordingly. Export what is about to go first if
it must be kept elsewhere; the sweep keeps no copy:

```sql
\copy (SELECT * FROM audit_events WHERE at < now() - interval '400 days') TO 'audit.csv' CSV HEADER
```

`kage serve` logs `audit events past their retention are deleted` with
the count when a sweep removed any.

The bandwidth counts (`bandwidth_usage`) and the health events
(`health_events`) go by the same setting, but stay longer where something
still asks for them: the counts and events of the budget's term that runs,
and of the last `personas.upgrade_backup_days` (F595). The log says
`bandwidth counts and health events past their retention are deleted`.

| Endpoint | What |
|---|---|
| `GET /v1/admin/personas[?state=…&all=true]` | The personas; live ones unless asked. |
| `GET /v1/admin/personas/{id}[?fingerprint=true]` | One persona, with its stored fingerprint when asked. `cooldowns` lists the hosts it stays away from after a refusal (`domain`: the host that showed it, which a redirect may have led to), each with `cooling_until`; the list of personas does not have it. |
| `POST /v1/admin/personas/{id}/retire` | Retire it: its sessions end, its cookies and its browser profile go the way of `docs/runbooks/personas.md`. |
| `POST /v1/admin/personas/{id}/regenerate` | Generate a new one behind the same proxy and retire it. When none can be generated, it stays. |
| `POST /v1/admin/personas/{id}/selftest` | The self-tests, in the server (below). |
| `GET /v1/admin/proxies[?all=true]` | The proxies, never with their user names or passwords. |
| `POST /v1/admin/proxies/{id}/health` | Probe one now. |
| `POST /v1/admin/proxies/{id}/replace` | Ask the provider for a replacement, inside the budget (`docs/runbooks/proxies.md`); the answer says what became of it. |
| `GET /v1/admin/pool` | Proxies by state, personas by state and engine, open browsers, the bandwidth budget. |
| `POST /v1/admin/policies/reload` | Read the policy files again now. A file that is invalid changes nothing and is `422`; so is an empty `domains.yaml`, which `domains: {}` clears instead (F127), and an empty `consent-dialogs.yaml` while recognisers are in force, which `{}` clears (F311). |
| `POST /v1/admin/sites/{site}/scout` | Give a site another scout ([above](#a-sites-scout)); `409 no_matching_persona` when nobody else may ask. A wildcard or a label over 63 characters is no site: `422 validation_failed`, `field: site`. |

### A self-test of a persona

`POST /v1/admin/personas/{id}/selftest` tests the http path when the
persona has one and `selftest.http.echo_url` is set, and the browser path
against `selftest.browser.pages`. `{"third_party": true}` uses the echo that
others run in place of yours, and loads their detection pages besides
yours; they see the address of the persona's proxy, so that is never done on
a timer.

It runs in the server: through the scheduler's gate, through the
forwarder, and in the browser context the persona has open when real work
holds it, which stays open afterwards. This is the way to test a persona
of a running server. The command-line self-tests (`kage persona selftest`)
run in their own process and meet `context_conflict` while the server
holds that persona's browser open, up to `scheduler.context_idle` after
its last page.

A test that fails cools the persona until one passes; one that passes ends
a cooling that waited for it. A path that cannot be tested is `skipped`
and says why.

## Readiness and metrics

`/healthz` answers while the process runs. `/readyz` is `200` when the
database answers, at least one persona of the `egress.mode` in force is
ready behind a usable proxy and at least one sidecar answers; otherwise `503` with the three checks (after
three seconds at most: what has not answered by then has failed), and
`503` with `status: "stopping"` from the moment the server is told to
stop, while the pages that are being read are waited for
(`jobs.wind_down`, 150 s; `docs/runbooks/fetching.md`, "Stopping the
server") and requests in flight finish (`server.shutdown_grace`, 30 s from
the signal). The listener stays open all that while, so a load balancer
or a watch is told `503`, never a reset connection; then it closes, and
what is still open gets `server.shutdown_grace` once more. The compose
file's `stop_grace_period` (200 s) covers both.

`mismatched_sidecars` names each sidecar that speaks another contract than
Kage's, with both versions: a container left behind at an upgrade
(`docs/runbooks/fetching.md`, "Upgrading Kage"). Kage fetches nothing with
it. While the other engine's sidecar is of this release `/readyz` stays
`200`: watch the member as well as the status.

Under `egress.mode: proxies` without a proxy provider and with nothing left
of an earlier one in the pool, Kage has nothing to fetch through and starts
none of what uses a browser. It then asks no sidecar: `checks` says
`persona: false` and `sidecar: false`, and `mismatched_sidecars` is empty,
also where both sidecars run and answer. The log says "no proxy provider is
configured" at the start. Configure one ([proxies.md](proxies.md)) or set
`egress.mode: direct`, and start Kage again.

`/metrics` on the API needs a key with the `admin` scope. For a Prometheus
on the compose network set `server.metrics_bind` (for example
`0.0.0.0:9464`): a second listener that serves `/metrics` and `/healthz`
without a key and nothing else. Never publish it on the host.

One scrape carries Kage's own series (spec §20), the personas by state,
the latest browser self-test score of each live persona (none while its
latest run read no page), and the series
of both sidecars. The API's own: `kage_api_requests_total{route,method,
status}`, `kage_api_request_duration_seconds`, `kage_api_requests_in_flight`
and `kage_api_refusals_total{code}`, which counts what was refused for the
key, its scope, its limits or the head of the request (`method` is one
HTTP defines, `other` for anything else a client sends, so the series
stay few whatever is sent; `scope_missing` is counted where a handler
asks for its scope, F182, `jobs_limited` where `POST /v1/jobs` refuses a
job and where `POST /v1/fetch` refuses a fetch for the key's open carried
ones, `sessions_limited` where `POST /v1/sessions` refuses a session for
the key's open ones, and `budget_exhausted` where a fetch spends its page): a rise of
`invalid_key` is someone guessing, of `scope_missing` a consumer with the
wrong key, of `jobs_limited` one that queues jobs faster than they are
worked, of `sessions_limited` one that opens sessions and does not end
them, of `rate_limited` one that needs a larger allowance or a slower
loop, of `budget_exhausted` a key whose day is spent.

The server's lock on its database (one server per database, ADR 0005):
`kage_server_lock_held` is 1 while the server's latest look (every 15 s)
found it holding the lock, and `kage_server_lock_confirmed_timestamp_seconds`
is when it last did. Scrape them from the metrics listener
(`server.metrics_bind`): during a cut the API's own `/metrics` cannot look
up the key and answers `503 unavailable`, while the listener serves the series the
server keeps itself whatever the database does. The age at a scrape,
`timestamp(m) - m` for `m` = `kage_server_lock_confirmed_timestamp_seconds`
(`time() - m` is taken at the rule's evaluation, up to an interval later),
stays under about 30 s on a healthy server (at most about 20 s at a scrape); past 30 s at a scrape the server is cut off from its database
(`KageServerLockUnconfirmed`), and it stops writing and stops by itself
45 to 50 s after its last confirmation, before Postgres could give the
lock to another server (spec §16.6). Whatever of its writes was still
under way then writes nothing of a job another server claimed: a job is
held under the token of its claim, and a write under a token that is not
the job's any more is refused (F249). The log says so at `info`, "the
job's lease was taken over by another claim", and the job goes on under
the server that holds it; it is never `paused` for `error` by it. A page
the two had under way at once is one request: "an item's request is
under way elsewhere as well" at `info`, and its item ends from the stored
result, or waits by itself as `request_under_way` for a minute while there
is none. The site may have been asked for it twice: the second visit is
logged at `info`, "an attempt whose number another worker of the job
wrote first is not stored", with the request, the number, the persona and
the outcome, and is not in the request's record. A job given back
`paused` with that reason looks again a minute later.
`kage_job_items_total` counts the item once. Ten such waits of one item
under one claim fail it `internal` with a `warn` line, "an item's
request was found written by another worker too many times": report it,
with the log around it. A request the run made itself that meets a record
fails its item the same way ("an item's own new request was written by
another worker"); a runner that lost its job logs it when the holder ran
the page meanwhile, and then says for the same job that its lease was
taken over by another claim. Without such a line, report it.

For jobs: `kage_jobs{job_type,state}` (a growing `paused` is sites that
are closed or personas that sleep; a growing `queued` is more work than
`jobs.max_running` takes), `kage_job_items{state}` for what waits and what
is being worked, `kage_jobs_accepted_total{job_type,level}` for what was
accepted, `kage_job_items_total{job_type,state,level}` and
`kage_jobs_finished_total{job_type,state}` for what ended and how, and
`kage_webhook_deliveries_pending` with
`kage_webhook_deliveries_total{event,result}`: deliveries that stay
pending, or a rise of `failed`, is a receiver to look at.

For crawls (a crawl is a job with `job_type="crawl"`):
`kage_crawl_pages_total{reached}` says how pages were reached (a share of
`typed` that grows is sites whose pages do not link to each other, or
browsers that are closed between pages), `kage_crawl_skipped_total{reason}`
what was known and not read (a rise of `hidden` is a site that sets
traps), and `kage_crawl_duplicates_total{kind}` what repeated.

## Input limits

| Setting | Default | Answer |
|---|---|---|
| `server.max_body_bytes` | 1 MiB | `413 payload_too_large`; a `Content-Length` beyond it on every endpoint, one that takes no body included |
| `server.body_read_timeout` | 30 s | `408 request_timeout` |
| `server.max_header_bytes`, `server.max_headers` | 16 KiB, 64 | `431 headers_too_large`. A head with more than twice `server.max_headers`, or well beyond twice `server.max_header_bytes` plus `server.max_uri_bytes` (40 KiB by default, request line included), is cut off by the HTTP layer itself: an empty `431` without `X-Request-Id`, and the connection is closed; so is a head that is not HTTP (`400`) |
| `server.header_read_timeout` | 10 s | The connection is closed: a client that trickles its headers, or sends nothing, is cut off |
| `server.max_uri_bytes` | 8 KiB | `414 uri_too_long` |
| `server.max_connections` | 1024 | Further connections wait in the accept queue |
| `server.request_timeout` | 30 s | `408 request_timeout`, for every endpoint but a fetch, a self-test and a proxy probe |

## The database pool

`database.max_connections` (10) is all of Kage's connections but the one that
holds the server's lock. What is written of sites' answers, and what jobs
write of their items, waits up to 10 minutes for a locked table, so it has a
share of the pool of its own and leaves the rest to everything else (F408):

| `database.max_connections` | For these writes | Of those, for records | Left at least |
|---|---|---|---|
| 1 | 1 | 1 | 0 |
| 2 | 1 | 1 | 1 |
| 3 | 1 | 1 | 2 |
| 4 | 2 | 1 | 2 |
| 5 | 3 | 1 | 2 |
| 10 | 7 | 4 | 3 |
| 20 | 14 | 8 | 6 |

Records are what nobody waits for: attempts, results, bodies, a job's items.
The other places are for what holds up a persona, a site or a caller until it
is written. A pool of 3 or less has one place for both, and a lock on
`attempts` then keeps the personas waiting too.

Behind a lock (`VACUUM FULL`, an index built without `CONCURRENTLY`, a
transaction left open in `psql`) the writes beyond the share wait for their
turn, their pages with them, and none is asked for again as long as each gets
its table within its 10 minutes. The log says so once the oldest has waited
5 s for its turn (a warning, `what sites answered waits to be written`, with
how many wait), and once more when none waits any longer, with the longest
wait (`longest_ms`). To see who holds the lock, ask `pg_blocking_pids()` for
the sessions of `pg_stat_activity` that wait.

The renewals of the jobs' leases take one more connection, one after the other;
one that waits a sixtieth of `jobs.lease` for a lock (100 ms at least, 2 s at
most) is given up and made again (`a job's lease could not be renewed` in the
log, once until it is renewed). A lease that runs out so costs nothing: the server claims no job it works
itself, and the next server claims only once this one is gone.

With 1 or 2 connections there are not two to leave free: with 1, a
locked table still stops everything. Give the pool at least 4, and more when
many pages are read at once: with one place for the records, one page's answer
is written after the other.

## Names and the SSRF guard

A target is refused before anything is fetched when its URL shows that it
is not a public site: a scheme other than http and https, credentials, a
literal address (unless `security.allow_ip_targets`, and never one in a
private, loopback, link-local, CGNAT or metadata range), `localhost`,
`*.local`, `*.internal` and their kin, a name of a single label, a name
with an empty label (`localhost..`, `127.0.0.1..`, `.example.org`). Every
redirect hop is checked the same way; a denied hop ends the fetch as
`ssrf_denied` and nothing read from it is returned. So are a batch's
items, a crawl's seeds, a flow's pages and a webhook's URL. Under
`egress.mode: direct` the operator may list names of its own network that
pass (`egress.direct.private_names`, `docs/runbooks/levels-and-egress.md`);
for a webhook's URL the list opens no name.

One dot at the end of a host is the name itself, the root of the DNS:
`example.org.` is the site `example.org`, paced, paused, cooled and cached
as one, and it is asked for and stored as `example.org` (F104).

Kage looks no name up by default: the proxy resolves, and a lookup from
this host would tell the name servers of every target who is asking.
`security.resolve_on_host: true` also resolves targets, the redirect hops
of the http path and webhook hosts here, with the system's resolver, and
refuses a name with an address in a denied range or with none. The hops
are resolved at every level, each before it is asked for: by the persona's
client of level 1 and by the plain client of level 0 alike, and a name this
host cannot look up counts as one with no address. A browser that a page or
a redirect led to such a name, where nothing answers, is no refusal: its
attempt ends as at any site that is not there. Turn it on when the
proxies are your own and could reach your own networks; leave it off
behind a residential provider.

## When a request is refused

| Code | Meaning |
|---|---|
| `missing_key`, `invalid_key`, `key_disabled` | `401`. A token that does not parse, a key that does not exist and a wrong secret are all `invalid_key`. |
| `scope_missing` | `403`; `scope` names the one the key lacks. |
| `invalid_request` | `400`: the body is not well-formed JSON, or a path parameter cannot be read (`%ff`). |
| `unsupported_media_type` | `415`: a body is sent as `application/json`, a `+json` type is another. |
| `validation_failed` | `422`; `field` names what is wrong. A field the API does not know is one, and so are a member given twice, a NUL character in a string, a null where a value belongs and a name outside an enumeration. |
| `rate_limited`, `concurrency_limited`, `budget_exhausted`, `jobs_limited` | `429`: the limits above, each with `Retry-After`. |
| `payload_too_large`, `uri_too_long`, `headers_too_large`, `request_timeout` | `413`, `414`, `431`, `408`: the limits above. |
| `invalid_url`, `ssrf_denied` | The target (above). |
| `header_denied`, `header_invalid`, `header_not_placeable` | A caller's header; `header` names it. |
| `level_required` | The request, an item of a batch with no `defaults.level`, a crawl's `defaults` or a flow names no `level`. Nothing is decided for the caller. |
| `level_below_policy` | The level is below the site's `min_level`; a request is never raised. |
| `level_unavailable` | Level 1 where no persona the request and the site's policy allow can have it: no browser major of the installation has a verified http profile, or only engines without one may serve the request (in this release Chrome 155; `level_one_engines` names those that have one). |
| `level_needs_http`, `level_kind_conflict`, `level_include_conflict` | What was asked does not fit the level: a method, a body or headers at level 2 or 3; a `fetch` or `xhr` at another level than 1; an `include` part that needs a browser at level 0 or 1. They were `render_needs_http`, `render_kind_conflict` and `render_include_conflict` in 1.x. |
| `session_needs_persona` | A session named at level 0, which has no persona. |
| `request_kind_needs_referer`, `preflight_required`, `mixed_content` | A script's request without its page, one whose preflight Kage cannot send as the browser does (a Chrome persona), or one of a page on `https` for plain `http`, which no browser sends. |
| `timeout_too_short`, `invalid_pacing` | `minimum_ms` says the least; a pacing profile that does not exist or leaves D9's bounds, or a `pacing` that names neither a `profile` nor a `custom` one, or both. |
| `cache_ttl_too_long` | `cache_ttl_s` is more than the site's results may be served for; `maximum_s` says the most. |
| `job_not_found` | `404`: no such job among those this key made (an operator's key reads every key's). |
| `idempotency_key_reused` | `409`: the `Idempotency-Key` made another job within the last day; `job_id` names it. |
| `webhook_origin_not_allowed` | `422`: the webhook's receiver is not in `webhooks.allowed_origins`. |
| `driver_input_denied` | `422`: a flow step with `human: false` on a site whose policy does not have `driver_input: true`. |
| `session_not_found`, `session_persona_conflict`, `no_matching_persona`, `sessions_limited` | Sessions (above). |
| `invalid_session_id` | `422`: a session's id is 1 to 64 letters, digits, `.`, `_` and `-`. |
| `result_not_found`, `artifact_not_found` | `404`: no such result or stored file, or none this key may read. |
| `persona_not_found`, `proxy_not_found`, `key_not_found` | `404`, of the admin endpoints. |
| `conflict` | `409`, of the admin endpoints: what was asked does not fit the state the persona, the proxy or the key is in; `reason` says why. |
| `not_found`, `method_not_allowed` | `404`, `405`: nothing is served under this path, or not for this method. |
| `unavailable` | `503`: no proxy pool is configured, the server is stopping (a fetch or a job sent once the stop began; send it to another server or again after the restart), or the database could not be reached before the site was asked (a site's scout or cached result, a session, the key's carried fetches, the pages it spent today, a job's `Idempotency-Key` or the key's open jobs looked up, a session's persona checked; send it again later), or before the API key itself or a new session's site's scout could be looked up (F267; nothing was done, no session was opened). Nothing was asked of the site, and no job and no result was stored. A cancel of a job, or any `GET` under `/v1`, that the database cannot answer now, an admin's also when its event cannot be written to the audit trail: send it again later (F406, F420); one that the database has not answered by `server.request_timeout` is `408 request_timeout`. A database lost while a job itself is written is `500 internal`: it may have been stored, and sending it again with its `Idempotency-Key` says so. A database lost while a page is fetched is `500 internal`: the site may have been asked already. |
| `internal` | `500`. The cause is in the log under `request_id`, never in the answer. |

A problem document may have further members, which say what a client needs to
act:

| Member | What it says |
|---|---|
| `field` | The member of the body that is wrong, by its path (`actions[2].human`). |
| `in` | `query` where `field` is a parameter of the query and not of the body. |
| `header` | The header that is wrong or cannot be set. |
| `item`, `step` | Which item of a batch, entry of a crawl's list (`field` names it) or step of a flow, counted from 0. |
| `include` | The part of `include` that the level does not have. |
| `maximum`, `maximum_s`, `minimum_ms` | The most, or the least, that is taken: a count, seconds, milliseconds. |
| `min_level`, `level_one_engines` | The least level the site's policy takes; the engines that can read at level 1. |
| `site` | The site whose policy or pacing refuses it. |
| `seed`, `sitemap` | The address of a crawl that was refused. |
| `origin` | The webhook's receiver that is not listed. |
| `scope` | The scope the key lacks. |
| `limit`, `retry_after_s` | The setting whose limit is reached; how many seconds to wait, as `Retry-After` says. |
| `open_jobs` and `max_open_jobs`, `queued_items` and `max_queued_items`, `open_carried` and `max_open_carried`, `open_sessions` and `max_open_sessions` | What the key has open, and how much it may have. |
| `job_id` | The job the `Idempotency-Key` made. |
| `session_id` | The session that is not open, or whose persona does not fit. |
| `constraint` | What the session's persona does not satisfy (`persona.countries`, say). |
| `persona`, `engine`, `country` | That persona, by the name its results have, its engine and its country (null where it is not known). |
| `reason` | Why an admin's request cannot be done: `retired`, `held` (in use now), `nothing_to_test`, `http_path_off`, `proxy_not_usable`, `egress_unsafe`, `no_provider`, `pool_idle` (`egress.mode: direct`), `not_probed`, `disabled` (a key), `other_contract` (a sidecar of another release). |
| `kept` | After a reload that was refused: the policies before it stay in force. |
