# Levels and egress

Since 2.0 every request says how much of a person Kage should be for it,
by a **camouflage level** from 0 to 3, and the operator says two things:
the lowest level each site may be read at (`min_level`), and which
connection carries the traffic (`egress.mode`). Spec §25 is the contract,
ADR 0012 the decision; this page is the practice.

**Below 3 Kage is not pretending to be a person.** Level 0 is a
well-behaved HTTP client that says it is Kage; levels 1 and 2 are a
persona with less of a person's behaviour. A request's level is the
caller's responsibility, and a site's floor is the operator's.

## The levels

| Level | Name | What runs | Persona | Pacing | What a site sees |
|---|---|---|---|---|---|
| 0 | plain | wreq with its own TLS and HTTP/2 settings and a minimal header set (`User-Agent`, `Accept`, `Accept-Encoding`); `User-Agent: kage/<version>` unless the caller or `egress.plain_user_agent` names another; the caller's headers and body as given; no cookie jar; redirects followed as a plain client follows them, each hop through the SSRF guard | none (`persona: null`) | none of a persona's: only the site's own limits (concurrency, requests per minute, the breaker's pause, the pause after server errors), the key's limits and its daily budget | a well-behaved HTTP client that says who it is |
| 1 | http-emulated | the persona's http client (spec §9): its verified browser profile, header tables, cookie jar and request kinds | yes | the persona's | a browser's wire fingerprint with no page behaviour |
| 2 | browser-fast | the persona's real browser, a still visit: the page is typed and loaded, nothing is scrolled, the pointer rests, no patience is drawn, and the persona dwells for the site policy's `min_dwell` drawn upward; captures, screenshots and extraction as at 3 | yes | the persona's pacing, visits and nights: they are the address's rhythm, not the page's | a real browser that loads a page and leaves |
| 3 | human | everything of 1.x: the behaviour engine, the patience, the reader's order, the floors of D40 and D44 | yes | the persona's | a person |

What a page costs:

| Level | Time a page | Bandwidth a page |
|---|---|---|
| 0 | one request: the response and its redirects, plus whatever the site's own limits make it wait | one request's bytes |
| 1 | one request, at the persona's pace | one request's bytes |
| 2 | a page load and the dwell: `min_dwell` drawn upward, one and a half times it at the median and under three times it 95 times in 100 (3 s and 6 s with the default `min_dwell` of 2 s), plus the persona's pacing between pages | a whole page load in a browser: its scripts, styles and images |
| 3 | the behaviour engine: about 35 s a page at the median, about 100 pages an hour per persona ([api.md](api.md#what-a-fetch-costs-and-what-a-request-may-shorten) has the table), plus the persona's pacing | a page load and what scrolling loads after it |

A browser page costs a few hundred kilobytes to a few megabytes of the
proxy plan; a session of a few hundred browser pages is a few hundred
megabytes to a gigabyte ([field-campaign.md](field-campaign.md)).

What a level takes of a request (spec §16.4). "refused" is
`validation_failed` naming the field; the other cells are the code the
API answers with:

| Field | 0 | 1 | 2 | 3 |
|---|---|---|---|---|
| `method`, `body`, `headers` | yes (level 0's list, below) | yes | `level_needs_http` | `level_needs_http` |
| `request_kind` `fetch`, `xhr` | `level_kind_conflict` | yes | `level_kind_conflict` | `level_kind_conflict` |
| `session_id` | `session_needs_persona` | yes | yes | yes |
| `persona` | refused | yes | yes | yes |
| `behavior` | refused | refused | refused | yes |
| `wait` | refused | refused | yes | yes |
| `pacing` | refused | yes | yes | yes |
| `include` `dom`, `xhr`, `screenshot`, `pdf`, `console` | `level_include_conflict` | `level_include_conflict` | yes | yes |
| `cache_ttl_s`, `extract` | yes | yes | yes | yes |
| `timeout_ms` at least | 1 000 | 1 000 | 15 000 | 15 000 |

Without `include`, levels 0 and 1 return `raw` and `headers`, levels 2
and 3 `dom` and `headers`. A batch's or a crawl's `visitors` is refused
at level 0, which has no persona to count; a flow is level 2 or 3 (a flow
is a browser), and a flow at level 2 takes no `behavior`. At level 0 a
crawl types every page and reads its links from the markup.

**Level 1 is for Firefox personas.** It needs a persona whose browser
major has a verified http profile. Of the shipped majors, Camoufox 156 has
one, `firefox_156`: Kage built it and checked it against its own capture of
the browser (ADR 0017, `docs/runbooks/fingerprint-echo.md`). Chrome 155
has none yet, because no published TLS library can send its ML-DSA
signature algorithms and trust anchors extension, so its personas are
browser-only. A level-1 request is therefore served by a Firefox persona.
It is refused with `level_unavailable` when only Chrome personas may serve
it (`persona.engines: [chromium]`, `--engine chromium`, or a site policy
whose `engines` names only Chromium), and in an installation whose
configured majors have no profile at all. `kage config check` shows which
engines have level 1: `egress.level_one` and `egress.level_one_engines`,
and `http.engines.<engine>.level_one`.

A Firefox persona generated before this release, while Firefox 156 was
browser-only, is stored without a profile. It gains `firefox_156` at the
next start of `kage serve`, with no engine upgrade and no migration (log
line `persona event` with `event=persona_http_profile_gained`).

Which level to ask for:

- **0** for a page that can be read with `curl`: a feed, a public API, a
  document the site serves to everybody.
- **2** for a site that needs a browser (its pages are built by scripts)
  but does not watch how they are read.
- **3** for a site that watches. A site that turned level 2 away is read
  at 3 or not at all.
- **1** for a page that needs no scripts but is answered only to a
  browser's connection and headers. Firefox personas serve it (above).

What a level never changes: persona handles, sessions, jobs, crawls,
flows, webhooks, extraction, the cache (its key includes the
level) and the shape of a result. The SSRF guard, the key's scopes and
rate limits and the daily page budget apply at every level. The result
says the level it was made at (`level`; null for a result of 1.x).

**Nothing escalates.** The level is the request's ceiling as much as
`min_level` is its floor: a block at level 0 or 1 is reported, never
retried in a browser. At level 0 a block (403, 429, a captcha, a
challenge, a soft block) is the answer at once and is never tried from
another address; a network failure, a timeout or a 5xx is tried again
from the same exit after a pause. A level-0 block cools no persona and
does not count on the site's breaker.

## A site's floor: `min_level`

```yaml
# policies/domains.yaml
defaults:
  min_level: 0
domains:
  "shop.example.org":
    min_level: 3
```

`min_level` (0 to 3, default 0) is the lowest level a request for the
domain may name. A request below it is refused with
`422 level_below_policy` (`kage fetch` says the same), and **a request is
never raised**: a caller who asked for level 0 did not ask for a browser,
and is told so instead of being given one. It cascades like every policy
field: an entry for `example.org` covers `shop.example.org` unless that
entry sets its own. Kage's own traffic (scouts, warm-up, self-tests) has no
request level and is not judged by it. `GET /v1/policies/domains/{domain}`
shows the floor in force for a host.

The shipped policy file sets `min_level: 3` for the detection pages
(`bot.sannysoft.com`, `abrahamjuliot.github.io`, `browserscan.net`,
`pixelscan.net`, `browserleaks.com`, `fingerprint.com`,
`demo.fingerprint.com`): only a person is shown to them, never a client
that is not pretending to be one. Raise a site's floor:

- for a site that watches, so that no caller reads it as less than a
  person by mistake;
- for every site the host's persona reads under `egress.mode: direct`
  (below).

## Egress: where requests leave from

`egress.mode` is the operator's choice, for the whole installation:

| | `proxies` (the default) | `direct` |
|---|---|---|
| Personas | one per proxy of the pool, as in 1.x | 1 to 4 host personas (`egress.direct.personas`) |
| Level 0 (`egress.plain`) | `pool`: through the site's scout's proxy | `host`: the host's own connection |
| Leaves from the host's own address | no request to a site; only requests to the outside services of a closed list, and to your own services ([proxies.md](proxies.md#what-leaves-from-the-hosts-own-address)) | everything |
| Leaves through the pool | everything | nothing: the pool is idle |
| Leak check, provider budget | yes | no |

`egress.plain` names level 0's exit and is fixed by the mode: unset, it is
the one the mode implies. **There is no mixed mode.** `proxies` with
`egress.plain: host` and `direct` with `egress.plain: pool` are refused at
load, at start and by `kage config check`: a site that sees a visitor move
from a residential address to the host's has seen a bot.

### Under the pool (`egress.mode: proxies`)

Everything is 1.x's ([proxies.md](proxies.md), [personas.md](personas.md)),
and level 0 leaves through one address per site, its **plain exit**. The
plain client reaches it through the forwarder under a credential of its
own (`plain-<proxy id>`), never a persona's. The reason is one sentence:
**an address that sends `kage/<version>` must never be one that reads it as
a person.** A persona that read a site from an address that also said
"kage" to it is a bot that said so. A site's plain exit is:

1. **one of the pool's own plain exits**, when it has any: an entry of a
   declared list without a country, which carries no persona and so reads
   no site as a person (ADR 0013). A site that has none yet gets one of
   the usable ones, by a draw seeded by the site, and keeps it while it
   lives (`site_exits`). While none of them is usable the site waits for one
   (below) and does not leave by its scout. An operator who wants level 0 at
   scale dedicates a few such entries to it ([proxies.md](proxies.md#plain-exits)). One that
   is given a country later carries a persona, which never reads a site the
   address served;
2. else the proxy of the site's **scout**, the persona that asks for its
   sitemaps and never reads the site (chosen by the scout rule when the
   site has none, and its scout from then on;
   [api.md](api.md#a-sites-scout)), so that one address per site is marked,
   not two. In a pool without a plain exit of its own
   the first level 0 fetch of a site therefore costs the site one reader:
   its scout reads none of its pages at levels 1 to 3. In a small pool one
   entry without a country avoids that.

The sitemaps of a level-0 crawl are asked for by the plain client from the
same exit, and read from what it got, as a scout's browser's are (F99). A
proxy that leaves by an older proxy's address
(`proxy_exit_shared`) carries no level 0.

A level-0 redirect to **another site** leaves from that site's own plain
exit, found the same way, never from the first site's (F166): the second
site must not get `kage/<version>` from an address that may read it as a
person. When the other site's exit cannot carry traffic the hop is not
asked for at all: the attempt ends `provider_error` with the reason
`hop_exit_unavailable` (a fetch is tried again after a pause, a job's page
as any failed attempt, a `POST` only where its request gives
`max_retries`). Each such hop marks one more address for that site only if it
is that site's own exit, which it already is.

When that exit cannot carry traffic, level 0 waits or is refused and is
never sent from another address: a fetch is answered `provider_error` with
the reason `plain_exit_unavailable` and a `retry_at`, and a job's page
waits (`paused`); that site's other pages in the job wait with it, whatever
their level, and other sites' pages go on. It happens when the site's plain
exit, or its scout's proxy, is in backoff or being replaced; when the pool has
plain exits of its own, the site has none of them yet, and none is usable (all are down, not
probed yet, or leave by another proxy's address); and, without plain exits of
the pool's own, when nobody may scout the site: a pool of one persona, or
every persona that is ready has read the site within
`egress.scout_quarantine` (30 days). Open sessions for the site are no
cause: when only their personas are left, one of them is the scout, and
its session is `409 session_persona_conflict`
at the site from then on (F264). What to do:

- Wait for the proxy ([proxies.md](proxies.md#states)).
- Where every plain exit of the pool's own is down, level 0 stands still for
  all sites that have no working exit, however many personas are ready:
  before 3.0.2 a site that had no exit yet left by its scout, and by an exit
  later, so it saw two addresses. `kage proxy list` shows the plain exits
  (`- (plain exit)` in the place of the country, or `- (exit shared)` for one
  that leaves by another proxy's address) and their states. Mend them,
  add another entry without a country, or take entries that will not work
  again off the list (`kage proxy retire` for those of a former provider):
  once the last one is retired, sites leave by their scouts.
- Give the site another scout, `POST /v1/admin/sites/{site}/scout`
  ([api.md](api.md#a-sites-scout)). The new scout's proxy is the site's plain
  exit from then on: one more address has then said "kage" to the site,
  and the scout before it, whose address may have said it too, reads the
  site like any persona from then on (spec §25). Do it for a proxy that
  will not be back soon.
- Ask for the page at level 2 or 3, which a persona reads from its own
  address.

The plain client's bytes are counted with `egress: pool` and against the
proxy plan's budget, and the pool's stops (a leak on record, the budget
used up) hold it as they hold every persona.

#### Proxies that could reach your own networks: `security.resolve_on_host`

A residential provider's exits cannot reach your networks, so by default
Kage looks no name up and leaves it to the proxy. Proxies of your own (a
declared list of self-hosted proxies) can: a public page's redirect, meta
refresh, script or form could send a browser to a name that resolves into
your network. Turn on `security.resolve_on_host` for such a pool;
`kage config check` warns about a declared list without it. Under the
setting (spec §19, F57):

- every target, every redirect hop of the http path and every webhook host
  is resolved on the Kage host, as before;
- the forwarder resolves every name it relays through a proxy (a browser's
  own requests, a page's redirect, a scout's sitemaps)
  and refuses one with an address in a private, loopback, link-local,
  metadata or other denied range, or one the host cannot look up, before
  the proxy is asked for it. The browser sees a connection that failed;
  the request ends `ssrf_denied`, never retried, nothing kept. A name the
  host cannot look up is no refusal where a page or a redirect led a browser
  to it: the attempt ends as at any site that is not there;
- a browser navigation's chain and a flow's pages are resolved again after
  the fact with the http path's own check, so a hop that got past the
  forwarder is `ssrf_denied` all the same. Each name is looked up once for
  that, eight at a time, and all the names of one page, or of all the pages
  of one flow, within ten seconds. With a resolver slower than that, a page
  that did answer ends `ssrf_denied` too. Two log lines tell that from a
  name that does not exist, both with the name as `host`. One lookup is
  given up after five seconds: at `debug`, "a name could not be looked up"
  has the `reason` "no answer within 5s", where a name that does not exist
  has the resolver's own words. And where a page or flow had too many slow
  names for the ten seconds: "the time for looking up the names a browser
  reached ran out before this one".

What it costs: the Kage host's resolver sees every name a page asks for
(the host's lookups are the operating system's, `getaddrinfo`), and the
forwarder looks each name up once per 30 seconds (a lookup that failed is
not kept: the next connection asks again). What it cannot do: the
proxy resolves the name again where it connects, and a name whose answer
changes between the two lookups is reached (the security review's G2).
`egress.direct.private_names` does not reach the pool: under the pool a
name of your own network is refused whatever it is called.

### The host's own connection (`egress.mode: direct`)

For an operator who runs Kage on a machine whose own connection may be
seen by the sites it reads. Under `direct`:

- **The host's rows.** One row per host persona stands in the pool:
  provider `host`, `host-1` to `host-4` in `kage proxy list`, address
  `host.invalid`, `healthy` from the start. Nothing is relayed to that
  address: the forwarder relays the persona's traffic with no upstream.
  A host row
  is never synced, probed, leak-checked, counted in the outage share or
  the capacity, or replaced (`kage proxy replace` answers that the
  provider cannot replace it).
- **The host personas** (`egress.direct.personas`, 1 by default, at most
  4: a few households behind one address, never a pool) are generated,
  warmed up, paced and self-tested like any persona
  ([personas.md](personas.md)).
- **Their place.** At start and once per `proxies.health.geo_interval`
  (1 d) Kage reads the host's own address (`proxies.health.host_ip_url`)
  and looks it up (`proxies.health.geo_url`), both directly from the
  host. Declared values win: `egress.direct.country`, and
  `egress.direct.locale` (a BCP 47 tag with that country as its region,
  `de-AT`, which needs `country`); a lookup then only verifies them, and
  two that disagree in a row are `geo_mismatch`. Behind a carrier NAT, a
  VPN or a lookup that places the host wrongly, declare them. With
  neither a declared country nor a lookup that answers there is no host
  persona, and only level 0 works (`kage config check` warns).
- **Their engines**: `egress.direct.engines`, a subset of
  `personas.mix`; unset, they are drawn from the mix.
- **The browsers' own calls** leave from the host's address: the
  forwarder looks each name up and connects with no upstream. Chromium
  asks `www.google.com`, `accounts.google.com` and
  `android.clients.google.com` within two seconds of a browser start and
  again with a growing pause while they fail, `www.google.com` at every
  request, and `content-autofill.googleapis.com` at a page with a form,
  with the form's signature (`docs/security-review.md`, T9)
  ([engine-chromium.md](engine-chromium.md), "What an idle browser
  costs"); Camoufox its media plugin hosts, Google's among them, 20 to 27
  seconds after a start ([engine-firefox.md](engine-firefox.md),
  "Camoufox's own calls"). The sites Kage reads see none of it; Google and
  Mozilla see the host's address, as they would see a browser of the
  machine's own (QA round three, bgcalls-01, bgcalls-02).
- **The pool is idle**: not synced, not probed, not used. Its personas
  wait unused and are scheduled again when the mode goes back to
  `proxies`. A provider that is still configured raises a warning in
  `kage config check` and in the log at start.
- **The forwarder still fronts every browser and client**, with no
  upstream: it resolves every target itself, refuses one that has any
  address in a private, loopback, CGNAT or ULA range (unless its name is
  in `private_names`, below), connects only to an address it checked, and
  counts every byte. Link-local, metadata and multicast addresses are
  refused for every name. A request whose target or redirect hop is
  refused so ends `ssrf_denied`, at its first attempt, at every level and
  in both engines (F102): the outcome of the guard, not a failed
  connection, so a name you forgot to list shows as what it is. A name
  that does not resolve at all, or none of whose addresses answers, is
  the site's failed connection (`connection_failed`,
  `navigation_failed` for a browser's page), with a server error's
  courtesy as a proxy's `5xx` for it is, never `proxy_failed`: the host's
  connection is no proxy, and nothing is reported to the pool (F246).
  The forwarder logs it at `info`: `the forwarder could not reach the
  target of a route with no upstream`.
- **`egress.direct.private_names`** lists exact host names (no scheme, no
  port, no path, no wildcard: `*.home.arpa` would match nothing and is
  refused; at most 64) that may resolve to a private or loopback
  address: the operator's own network. A name that no public site has may
  stand there too: one under `home.arpa`, `lan`, `local`, `internal`,
  `home`, `corp` or `intranet`, or of a single label (`printer`). It is
  fetched where it is asked for, on a redirect, in a crawl and its
  sitemaps, and by a browser (before F613 it was `422 ssrf_denied`,
  listed or not). The list opens exactly the names it holds: with
  `nas.home.arpa` in it, `tv.home.arpa` and `disk.nas.home.arpa` stay
  refused. No list opens `localhost`, `localdomain` or a name under them,
  and a webhook's receiver has its own list
  (`webhooks.private_origins`). `kage config check` warns while
  the list is not empty, and about a name it cannot open. List only what you run yourself. With
  `security.resolve_on_host` on as well, the guard's own lookup follows
  the list: a listed name is fetched, not refused at acceptance (before
  F181 it was `422 ssrf_denied`). A redirect to a listed name spelled
  with its one trailing dot (`nas.home.arpa.`) is that name.
- **No leak check and no provider budget.** There is no proxy to leak
  through, and the pool's stops do not hold the host's connection. Bytes
  are still counted, with `egress: host` (`bandwidth_usage.egress`,
  `kage_bandwidth_bytes_total{egress="host"}`), and do not count against
  `bandwidth.monthly_cap_gb`.
- **Level 0 leaves from the host** (`egress.plain: host`), and asks for a
  site's sitemaps from there.

**One address for everything.** Under `direct` a site read at level 0
and at level 2 or 3 sees one address send `kage/<version>` and a
browser. The guard is the site's floor: set `min_level: 2` (or 3) for
every site the host persona reads, so that nobody reads it at level 0
from the same address.

**A lone host persona is its own scout.** With `egress.direct.personas:
1` nobody else can ask a site for its sitemaps, so the persona that
reads the site asks for them itself: one address both reads a site and
asks for its `/sitemap.xml`, which is the mark the scout rule exists to
avoid. With more host personas another one asks, but every one of them
has the host's address: the scout keeps a persona apart, not an address.
Under `direct`, leave `use_sitemaps` off (the default) and name no
`sitemaps` for the sites the host reads unless their sitemaps are worth
that mark.

**Changing the mode.** From `direct` to `proxies`, the host's rows are
retired at the next start (`egress_mode`) and their personas with them:
their profiles are archived and deleted after `personas.retention_days`.
Going back to `direct` makes new host personas that know nothing of the
old ones. The pool's personas outlive a stretch under `direct` unused: they
get no session and do not make `/readyz` say `ready`, which it does once a
host persona is. A session that was open on a persona of the other mode has
ended (`404 session_not_found`): open it again (F648).

To switch, set the keys in `kage.yaml`, or in a compose deployment the
mode in `deploy/.env` (`KAGE_EGRESS_MODE=direct`, which the shipped
`compose.yaml` passes to `kage`) and the rest as environment of the `kage`
service (`KAGE__EGRESS__DIRECT__COUNTRY: AT`) in an override file of your
own (`deploy/compose.override.yaml`), and recreate `kage` with both files.
Compose reads `deploy/compose.override.yaml` only when it finds the files
itself; a command that names `--file` reads exactly what it names. With
an override, every command names both files, `docker compose --file
deploy/compose.yaml --file deploy/compose.override.yaml ...`: one that
names only `compose.yaml`, as the commands of these runbooks do, recreates
the service without it, and nothing says so. (QA round three, ops-01.) In `kage.yaml` the
keys are:

```yaml
egress:
  mode: direct
  direct:
    personas: 1
    country: AT
    locale: de-AT
    engines: [firefox]
    private_names: []
```

## The plain client's name: `egress.plain_user_agent`

A level-0 request that names no `User-Agent` sends `kage/<version>`
(`kage/2.0.0`). An operator may give it another name, 1 to 256 printable
ASCII characters; the useful form names the client and a page that says
who runs it and how to reach them:

```yaml
egress:
  plain_user_agent: "acme-bot/1 (+https://acme.example/bot)"
```

A request may set its own `User-Agent` at level 0: the caller's headers
are its request as given. A browser's `User-Agent` there does not make the
client a browser (its TLS, HTTP/2 settings and header set stay the plain
client's); it is the caller's request, not camouflage.

## Sites under a private certificate authority: `http.ca_file`

Levels 0 and 1 trust the public certificate authorities wreq ships
(Mozilla's list) and nothing else, so a site whose certificate a private
authority signed (an intranet's, a lab's, a test world's) is refused at
the handshake: `connection_failed` ("the TLS handshake with the target
failed: the site's certificate was refused"). To read such sites at level
0, name the authority's certificate in the configuration (F191):

```yaml
http:
  # PEM, one or more certificates of the authorities the http path trusts
  # besides the public ones. None by default.
  ca_file: /etc/kage/private-ca.pem
```

or `KAGE__HTTP__CA_FILE=/etc/kage/private-ca.pem`. The persona's http
clients, the plain client of level 0, the proxy health probe's clients
(so that `proxies.health.echo_url` may be an echo of your own under that
authority) and the proxy provider's API client add the file to their
roots; the browsers of levels 2 and 3 do not (their
trust store is the persona's profile's). `kage config check` and the
server's start refuse a file that cannot be read or holds no certificate,
naming the key. The self-test's `selftest.http.echo_ca_file` stays the
self-test's alone.

What it must never be: the root of a public authority, or any authority
whose key someone else holds. A root added here is trusted for every name,
not only for your sites: whoever holds its key can stand in for any site
level 0 reads, and for the provider's API with your key. Use an authority
made for your own sites, keep its key off the Kage host, and prefer one
whose certificate is constrained to your names (`nameConstraints`). Kage
does not check what the file holds beyond that it is PEM; a public
authority's root added by mistake changes nothing for the public sites
(they are trusted already) and widens nothing, but a private one made for
another purpose does.

A certificate level 0 refuses (expired, the wrong name, an authority it
does not trust) is the site's answer, not the proxy's: the proxy opened
the tunnel and the site's TLS was refused, so the attempt is
`connection_failed` with a server error's courtesy, and the proxy is not
blamed or probed (F170). Before 2.1 it was `proxy_failed`.

## A caller's `Cookie` and `Authorization` at level 0

At level 0 the caller's headers are sent as given, `User-Agent`, `Cookie`
and `Authorization` included; only the transport's own headers,
`Proxy-*`, the forwarding family (`X-Forwarded-*`, `Forwarded`,
`X-Real-IP`, …) and `Accept-Encoding` are refused (`header_denied`).

- A caller's `Cookie` and `Authorization` go to the request's origin only
  and are dropped on a redirect to another origin (another scheme, host or
  port). So is every other header but ten, `X-Api-Key` and a `Referer`
  included; the caller's `User-Agent` and `Accept-Language` go on (F307).
  Ask for the final address. The list is in [api.md](api.md#what-only-the-http-path-sends).
- `Cookie` and `Authorization` are never logged, and the stored request
  keeps their names with `[redacted]` values.
- A job refuses them (`header_denied`): a job keeps its items until they
  run. A fetch that is carried on as a job after a restart is not made
  again without them; it ends `interrupted`. One that would have to wait longer
  than the five minutes a job's page waits in the scheduler ends at once with the
  reason (`domain_paused` and the like) and, when it is known, `retry_at`
  (F536).
- The plain client keeps no cookie jar: cookies a redirect chain sets
  live for that chain only, and are not sent where the caller's own `Cookie`
  is.

Kage holds no credential for any site and never logs in. A key with the
`fetch` scope can make Kage send the caller's own token to any site the
SSRF guard allows, from the scout's address or the host's, at the key's
rate: give that scope to consumers you would let use that address.

## Checking a deployment

`kage config check` validates the configuration and the policies (a
policy file with a key Kage does not know, or a crossing of the modes,
is refused there) and reports where requests leave from:

```json
"egress": {
  "mode": "direct",
  "plain": "host",
  "plain_user_agent": "kage/2.0.0",
  "host_personas": 1,
  "level_one": false,
  "warnings": [
    "egress.mode is direct and a proxy provider is configured: the pool is idle, neither synced, probed nor used"
  ]
}
```

| Warning | Meaning |
|---|---|
| `egress.mode is direct and a proxy provider is configured` | The pool is idle. Remove the provider's key, or go back to `proxies`. |
| `egress.mode is direct with neither egress.direct.country nor proxies.health.geo_url` | No host persona can be made: only level 0 works. Declare the country. |
| `egress.direct.private_names lets … name(s) resolve to a private or loopback address` | The names that may reach your own network from the host's connection. |
| `egress.direct.private_names holds …, which is refused all the same` | `localhost`, `localdomain` and what is under them name this machine; take them out of the list and give the service a name of its own. |

Then one request at each level you mean to use, against a site you may
fetch:

```bash
docker compose --file deploy/compose.yaml exec kage \
    kage fetch https://example.org/ --level 0
```

```text
ok  200  https://example.org/
request 0192…  result 0192…
attempts:
  1  http     plain     exit pool  ok  200  412 ms
…
```

A level-0 attempt names its exit (`exit pool` or `exit host`, never an
address) where another names its persona. `--persona`, `--engine` and
`--pacing` are refused at level 0; a level below the site's floor is
refused with `level_below_policy`, and level 1 is refused with
`level_unavailable` when no engine it allows has it. Under `direct`, `kage proxy list` shows the host's
rows and `kage persona list` their personas.

## Upgrading from 1.x

2.0.0 breaks every 1.x request on purpose: nothing is decided for the
caller.

1. **Drain the job queues first.** The database is not taken over (step 7),
   so a job that is still open is lost. Stop sending jobs and
   wait until none is `queued`, `running` or `paused`
   (`kage_jobs{state=~"queued|running|paused"}`, or `SELECT state,
   count(*) FROM jobs GROUP BY state;`), or cancel what may go
   (`POST /v1/jobs/{id}/cancel`).
2. **Remove `render` from `policies/domains.yaml`.** The shipped 1.x file
   had `render: auto` under `defaults`; a file that still has `render`,
   anywhere, is refused as one with an unknown key. Delete the
   key; where a site had `render: browser` because it watches, give it
   `min_level: 3`. The 2.0 file sets `min_level: 3` for the detection
   pages.
3. **Remove `escalate` from your own block signatures.** A rule with it
   is refused: nothing escalates.
4. **Make every request name `level`**: a fetch, every item of a batch
   (its own or `defaults.level`), a crawl's `defaults.level`, a flow's
   `level` (2 or 3), and `kage fetch --level` (`--render` is refused).
   1.x's `render: browser` was level 3; `render: http` was level 1, which
   only Firefox personas serve (above): where none may, such a request
   becomes 0 or 2; `render: auto` has no equivalent: choose.
5. **Rename the error codes your clients match on:**

   | 1.x | 2.0 |
   |---|---|
   | `render_needs_http` | `level_needs_http` |
   | `render_kind_conflict` | `level_kind_conflict` |
   | `render_include_conflict` | `level_include_conflict` |
   | | `level_required`, `level_below_policy`, `level_unavailable`, `session_needs_persona` (new) |

   A result has `level` and no `escalated`; an attempt at level 0 has
   `persona` and `engine` null and says its `exit`. The policy preview says
   `min_level` in place of `first_render`.
6. **Dashboards and alerts.** `kage_requests_total`, `kage_attempts_total`
   and `kage_attempt_duration_seconds` carry `level` (`"0"` to `"3"`) in
   place of `render`, and `kage_jobs_accepted_total` and
   `kage_job_items_total` gain it. The shipped dashboards and alert rules
   follow (KageBlockRateAboveThreshold leaves out the blocks of level 0,
   which the breaker never counts); a query or rule of your own that says
   `render="browser"` reads `level=~"2|3"`, and `render="http"`
   `level=~"0|1"`. `kage_scheduler_in_flight` keeps its `render`.
7. **Start with an empty database.** Since 3.0.0 Kage does not take over that
   of an earlier release: [fetching.md](fetching.md#upgrading-from-2x) says
   what goes with it and how.
8. Start, and run `kage config check`. Without
   an `egress` section a 1.x configuration is `egress.mode: proxies`, as
   before.
