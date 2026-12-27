# Runbook: the proxy pool

How the pool gets its proxies, what it does with them, and what an operator
does when it raises an alert. Spec §7 is the contract and ADR 0013 the
decision behind the providers and the declared list; this page is the
practice.

## Three ways to run

| | Webshare | A declared list | No proxies |
|---|---|---|---|
| What carries the traffic | Webshare's static residential proxies | the proxies of any vendor, listed by the operator | the host's own connection (`egress.mode: direct`) |
| Where the list comes from | the Webshare API, synced every 10 min | `KAGE__PROXIES__STATIC_LIST` or its `_FILE`, or a vendor's [list at a URL](#a-list-at-a-url), read again at every sync | none |
| Where a persona's country, language and zone come from | the observed geo of the address; Webshare's country only until a lookup answers | what the entry declares; a lookup only verifies it | the host's own lookup, or `egress.direct.country`/`locale`/`timezone` |
| Replacement, replaced log, account, traffic stats | yes | no: a proxy that keeps failing waits until the list is edited | no |
| Echo the probes read | Webshare's own | the public echo, or the operator's own | none: nothing is probed |
| Section | [Webshare](#webshare) | [A declared list](#a-declared-list) | [levels-and-egress.md](levels-and-egress.md#the-hosts-own-connection-egressmode-direct) |

`proxies.provider` chooses: `auto` (the default) takes Webshare when its key
is set, else the declared list when one is set, else the lists at a URL when
sources are set, else none; `webshare`, `static`, `list_url` and `none` name
one. `kage config check` reports what is in force
under `proxies.provider`, what it can do (`proxies.capabilities`,
`proxies.unsupported`), the endpoints the probes read
(`proxies.health_endpoints`) and what deserves a second look
(`proxies.warnings`).

## What runs

`kage serve` runs two loops when a proxy provider is configured:

- **Upkeep** syncs the pool with the provider's list at start and every
  `proxies.sync_interval` (10 min), reads the provider account when the
  provider keeps one, ends backoffs that ran out, and requests and follows
  replacements when the provider makes them.
- **Health checks** probe every proxy on its own schedule (5 min, give or
  take a quarter), read the host's own public address at start and hourly,
  and look up reputations once a day when a key is set.

Without a provider the pool of a new installation stays empty, neither loop
runs, and nothing is fetched through a persona: under `egress.mode: proxies`
(the default) Kage never connects to a target from the host's own address.
When the provider goes missing from the configuration later, the proxies
already stored are still health-checked, so a leak is still seen, but the
pool is no longer synced and nothing is replaced; the log says so at start.

Under `egress.mode: direct` the host's own connection carries everything
and the pool is idle: neither loop runs, nothing is synced, probed or used,
`kage proxy health`, `kage proxy list --sync` and the admin probe refuse with
"the pool is idle under egress.mode direct", and the pool's personas wait
(below, "The host's own rows", and
[levels-and-egress.md](levels-and-egress.md)).

The `kage proxy` commands work on the same database and may run next to the
server. Each prints a table, or one JSON document with `--json`; logs go to
stderr. `kage proxy list` and `kage proxy health` end with the provider and
what it does not offer, for example
`provider: static (lists only; replacement, replaced_log, account and stats unsupported)`.

## What a provider can do

Every provider lists its proxies. The rest is optional, and a provider says
what it offers (`ProxyProvider::capabilities`, spec §7.1):

| Operation | Webshare | Declared list | Without it |
|---|---|---|---|
| `replacement` | yes | no | a proxy due for replacement stays in backoff, probed at the cap, until its address answers again or the operator edits the list; the event `replacement_unsupported` (info) says so once per episode; `kage proxy replace` and the admin endpoint answer `unsupported` |
| `replaced_log` | yes | no | a proxy missing from the list is retired after `proxies.missing_syncs` syncs only |
| `account` | yes | no | no plan, quota or term is read; the replacement budget is counted per UTC month; `kage proxy list` prints no account line |
| `stats` | yes | no | the bandwidth budget is judged on Kage's own count only; the vendor may bill more (its own traffic, other tools on the same plan) |
| an echo of its own | `https://ipv4.webshare.io/` | none | the probes read the public echo, or the operator's own (below) |

Another vendor's API (replacement, account) is a provider module of its own:
`CONTRIBUTING.md`, "Adding a proxy provider".

### A provider that refuses a target

Providers keep blocklists of their own, and a proxy may refuse to carry a
target: a `4xx` other than `407` to the `CONNECT` (mostly `403`). That is
not a failure of the proxy: an attempt whose own page was refused so ends
`provider_error` with the reason `proxy_refused` and is not tried again
(every proxy of the provider refuses alike), and nothing is counted
against the proxy (no
setting aside of its persona, no report to the pool, no probe) or against
the site (no cooldown, no breaker, no pause) (spec §8.3, F189). The
forwarder logs each refusal at `info`:

    the proxy refused a tunnel to the target  proxy=<id> host=<target host> port=443 status=403

Many such lines for one target and every proxy of a provider are its
blocklist at work; another provider, or level 0 from a plain exit of
another, is the way to that site. A `5xx` to the `CONNECT` (`502`, `503`,
`504`) is no refusal: the exit could not reach the target, or the proxy
is overloaded now. The attempt is the target's failed connection
(`connection_failed`, `navigation_failed` for a browser's page) with a
server error's courtesy, as a tunnel that opened and broke is: tried
again by another persona within `max_retries`, nothing reported to the
pool, and counted in the site's row of server errors (three in a row
pause the site; QA round four's guard-03).
The forwarder logs it at `info`:

    the proxy could not reach the target of a tunnel  proxy=<id> host=<target host> port=443 status=502

Many such lines for one proxy and many targets are a proxy that is
overloaded or whose exit is down; its health probe sets it aside. Any
other answer to the `CONNECT` than a success, a `4xx` or a `5xx` (a
`3xx` of a captive portal, say) is the proxy's own failure. A plain `http://` target refused the same
way gives an empty error answer that Kage cannot tell from the site's
(`navigation_failed`, nobody's block; [fetching.md](fetching.md)).

## Webshare

1. Create an API key in the Webshare dashboard and set
   `KAGE__WEBSHARE__API_KEY` (or `KAGE__WEBSHARE__API_KEY_FILE`). With the
   compose file, put `KAGE_WEBSHARE_API_KEY=...` into `deploy/.env`.
2. **Switch off Webshare's automatic replacement.** In the dashboard, under
   the proxy settings, turn off all four: replace invalid proxies, replace
   proxies with low country confidence, replace proxies out of rotation,
   replace proxies failing site checks. Otherwise Webshare swaps an address
   whenever it sees fit, and the persona that lived on it is lost without
   Kage having decided it. Kage only reads these settings: while one is on,
   `kage proxy list --sync` says so and the alert
   `provider_auto_replace_enabled` is raised. One setting is accepted by
   default and raises nothing, `auto_replace_invalid_proxies`: Webshare
   then replaces only an address its own checks find dead, which Kage
   could not use anyway (`webshare.accepted_auto_replace`; an empty list
   accepts none). A swap made for an accepted reason is recorded as
   `provider_replaced_proxy` at info; the old proxy is retired with its
   persona and the new address gets a new persona, exactly as when Kage
   replaces one.
3. If the account has more than one plan, set `webshare.plan_id`.
4. Optional: an AbuseIPDB key in `KAGE__REPUTATION__ABUSEIPDB_KEY`
   (`KAGE_ABUSEIPDB_KEY` in `deploy/.env`) switches the daily reputation
   lookups on. The free tier allows 1,000 lookups a day; a pool of 20 uses
   20.

The client keeps its own request rate below Webshare's limits (240 a minute
in general, 60 a minute on the list endpoints) and waits as long as a 429
says. A persona on a Webshare proxy takes its country, language and zone
from where the geo lookup places the address; Webshare's own country is the
fallback until a lookup answers, and a lookup that disagrees with it twice
is `proxy_geo_mismatch` (the persona goes by the lookup).

## A declared list

The way to run Kage on the proxies of any vendor. The operator lists the
proxies and **declares** where each one's exit is: its persona is made from
that declaration, and a geo lookup only verifies it.

### The entry

The YAML form covers everything:

```yaml
proxies:
  - id: vienna-1                 # optional; host:port when not given
    host: 198.51.100.10
    port: 8080
    username: user
    password: "pa:ss"            # quoted: it holds a colon
    country: AT                  # ISO 3166-1 alpha-2; needed for a persona
    locale: de-AT                # optional, BCP 47: language-REGION, REGION = country
    timezone: Europe/Vienna      # optional, IANA
    city: Vienna                 # optional, informational
  - id: paris-1
    url: http://user:pa%3Ass@198.51.100.11:8080   # instead of host, port, username and password
    country: FR
```

The line form is Webshare's list download with Kage's two optional fields,
one proxy per line. A line that begins with `#` is a comment:

```text
198.51.100.10:8080:username:password
198.51.100.11:8080:username:password:DE
198.51.100.12:8080:username:password:CH:fr-CH
198.51.100.13:8080
198.51.100.14:8080:::DE
```

- **A comment in the line form has a line of its own.** Behind an entry it is
  refused, since Kage cannot tell it from a password: `#` belongs to a
  password (`pa#ss`, `#pass`). Only a password with a space right before its
  `#` needs the YAML form, in quotes. In the YAML form `# …` after a value is
  a comment, as YAML has it. Comments and blank lines above the list, and the
  byte order mark some editors write, change nothing in either form.
- **A proxy without a login**, which your vendor lets this host use by its
  address: leave user name and password both out (`host:port`, or in YAML
  neither field, or a `url` without them). With a country the line form
  keeps their two places, empty: `host:port:::DE`. Kage then sends the
  proxy no login at all. Half a login is refused: a user name goes with a
  password. The vendor must allow the address Kage leaves the host by; a
  proxy that does not know it answers `407`, and `kage proxy health` says
  `proxy_auth`, as for a wrong password. Whoever else leaves by that
  address can use the proxy too.
- **`country`** is the claim a persona is made from. **An entry without one
  gets no persona and serves as a plain exit only** (level 0, below);
  `kage serve` warns about such entries at start and `kage config check`
  lists them (`proxies.plain_exits`).
- **`locale`** overrides the country's primary language (Swiss French:
  `CH` with `fr-CH`). It needs `country`, and its region must be that
  country.
- **`timezone`** wins over the lookup's zone; without it the zone is the
  lookup's when the lookup agrees on the country, else the country's main
  zone. Name it for a country of several zones (the United States,
  Canada, Spain's Canaries, Portugal's Azores).
- **`city`** is shown and stored, never compared and never a position:
  vendors and lookup services name cities differently.
- A persona's languages are the list its browser ships for the declared
  language (Chrome in Austria `de-DE, de, en-US, en`, Firefox
  `de, en-US, en`; `docs/runbooks/personas.md`).
- What no persona can be made from is refused at load, at
  `kage config check`, and when the file changes (below), naming the entry
  and never its content: a country the browser tables do not know without
  a locale whose language they know (the known countries are listed in the
  message: AT, BE, CA, CH, DE, ES, FR, GB, IE, IT, LU, NL, PL, PT, RO, SE,
  US; a locale may be in de, fr, it, en, nl, es, pl, pt, ro or sv), a
  locale without a country or in another region, a zone that is no IANA
  zone, a `url` that is not `http` (SOCKS5 is not supported), and two
  entries with the same proxy and login, which would put two personas on
  one address.
- **A gateway** (one host and port, the exit chosen by the user name or the
  password) lists many entries on one `host:port`. Their ids would collide:
  give each an `id`, in the YAML form. Two entries that turn out to leave
  by one address are found by the probes (below, `proxy_exit_shared`).

### Giving the list, and changing it

The list holds passwords: it is a secret, set in
`KAGE__PROXIES__STATIC_LIST` or in a file named by
`KAGE__PROXIES__STATIC_LIST_FILE`, never in the configuration file. With
the shipped compose file, name the file in `deploy/.env`
(`KAGE_STATIC_LIST_FILE=<path>`, absolute or relative to `deploy/`): the
`kage` service mounts it read-only and is told where. Let only the
container's user read it: `sudo chown 65532 <file> && sudo chmod 0400
<file>`.

The path in `deploy/.env` is always one of the host. In compose kage reads
the file as `/run/kage/static-list` (`/run/kage/list-sources` for
`KAGE_LIST_SOURCES_FILE`). With `just dev` kage runs on the host and opens
that very file, so there your own user must be able to read it, not 65532.

- **A file is read again at every sync** (`proxies.sync_interval`, 10 min)
  and at once by `kage proxy list --sync`. A new entry is adopted (`new`,
  probed, a persona); an entry taken out is retired after
  `proxies.missing_syncs` (3) syncs; changed credentials are sealed again;
  an `id` at another host or port is a new proxy, and the old one is retired at
  that sync, its persona with it. In compose, write into the file
  and do not replace it: the container keeps the file it was started with,
  and does not see one that `mv`, `sed -i` or an editor put in its place
  until `docker compose --file deploy/compose.yaml up --detach
  --force-recreate --no-deps kage`.
- **An edit that does not parse changes nothing**: the last good list stays
  in force and `static_list_invalid` (warning) names the entry and the rule,
  or the line where the text is no YAML. Mend the file; the next sync takes
  it.
- **A file that is gone or may not be read changes nothing either**: the same
  alert says that it cannot be read, and why. Only a server that starts needs
  it: it refuses to, and names `KAGE__PROXIES__STATIC_LIST_FILE`, which the
  shipped compose file sets from `KAGE_STATIC_LIST_FILE`.
- **Write into the file, do not replace it, where it alone is mounted**, as
  the shipped compose file mounts it. `sed -i`, many editors, and `mv` or
  `git pull` put a new file under the old name, and the container goes on
  reading the old one: no sync sees the edit, and nothing is raised. Save with
  an editor that writes in place (`nano`), or with
  `sudo tee <file> < new-list > /dev/null`. Or restart the service, which
  mounts the name again: `docker compose --file deploy/compose.yaml restart
  kage`.
- A list in the variable needs a restart:
  `docker compose --file deploy/compose.yaml up --detach --wait kage`.
- **A shorter list is believed, however much shorter**: the file is your
  word. `kage proxy list --sync` says how many entries went and how many
  proxies were retired (`"sync"` in `--json`), and the log has the same
  line at every sync that misses some of a list it believes. Until the server's third sync
  without them the entries are only waited for (a command counts its own
  one sync): put back what went by mistake. An
  **empty** list retires nothing (`provider_list_suspect`): a file that was
  just truncated looks the same. The server starts on an empty file too and
  warns that the list names no proxy; it takes the first entry at the next
  sync.

### A list at a URL

A vendor without an API often has a download link for its list. Kage can
read it there, so that a proxy the vendor swaps needs no edit of yours. Name
the links in a file, one source for each country or group you order:

```yaml
sources:
  - name: vienna              # what logs and errors call it
    url: https://vendor.example/download?token=…
    country: AT
    timezone: Europe/Vienna   # optional, as locale and city are
  - name: exits
    url: https://vendor.example/download?token=…&group=2
```

and point `KAGE_LIST_SOURCES_FILE` in `deploy/.env` at it (or set
`KAGE__LIST_URL__SOURCES` or its `_FILE` yourself). The file is a secret
like the list: whoever has a link has your proxies' logins. Let only the
container's user read it. The sources are read at start and the lists at
every sync, so a changed source needs a restart. `up` does not notice that
a mounted file changed:

```bash
docker compose --file deploy/compose.yaml restart kage
```

- **The list is fetched from this server's own address**, not through a
  proxy: the vendor sees it. Sites never do
  ([below](#what-leaves-from-the-hosts-own-address)).
- **The link must be https and answer itself.** A redirect is not followed,
  since the token would go with it: use the address it leads to.
- **One proxy per line**, `host:port:user:password`, or `host:port` when
  the vendor lets this server in by its address. Choose that format in the
  vendor's dashboard. A gateway's list, one host and port for all, needs an
  `id` for each entry: that is a declared list. CSV, JSON and
  `user:pass@host:port` are refused. The country is the source's: a line
  with one of its own is refused.
- **A list that may have been cut on its way is refused**: when the vendor's
  server does not say how long its answer is, the last line must end with a
  line break. If every sync says "may be cut", ask the vendor for that.
- **A source that fails stops the sync, and nothing else.** The pool keeps
  every proxy it has, `provider_sync_failed` (warning) says which source
  and what kind of failure, and the next sync tries again.
- **A list that comes back much shorter is not believed** (less than half:
  `provider_list_suspect`), unlike a file of your own: it is the
  vendor's word. That holds when you take a source out as well: to
  replace one, add the new source first and take the old one out when its
  proxies are in the pool. When the list is right and is to stay that short, say so:
  `kage proxy retire` ([below](#retiring-what-no-list-names)).
- **Everything else is as for a declared list**: what you say about the
  country is a declaration, a source without one gives plain exits, and the
  probes read the public echo.

`kage config check` names the sources with what they declare, never the
URLs.

**One provider is synced at a time**: `proxies.provider` says which
(`auto` prefers Webshare, then a declared list, then these). What happens to
the pool when you change it is [below](#changing-the-provider).

### Verification by the lookup

Where a geo lookup is possible (`proxies.health.geo_url`, on by default,
through the proxy), Kage looks the exit address up at the first probe, when
it changes, and once a day. A lookup that agrees on the country gives the
persona its zone (unless one is declared) and a position near it. **Two
lookups in a row that place the address in another country are
`proxy_geo_mismatch`**: the proxy is `degraded` and stays usable, and the
persona keeps its declared identity. The alert says what a site with a geo
database would see: a browser that claims the declared country from an
address the lookup places elsewhere. To resolve it:

- the declaration is wrong: correct it (below);
- the address is not worth a persona there: leave its `country` out, and
  it serves as a plain exit;
- the lookup service is wrong for your vendor's addresses: switch the
  lookup off with `proxies.health.geo_url: null` (the key is the switch;
  nothing is verified then).

### Correcting a declaration

- **Another country, or another language** makes a new persona: the old one
  is retired (`declaration_changed`), its profile archived, and a new one
  is generated from the corrected declaration and warms up. Its cookies and
  history were made under the wrong identity, and a new device behind the
  same address is what a household looks like.
- **Another zone or city** in the same country and language moves the
  persona: its zone follows at once (`persona_geo_updated`, info).
- **No country any more**: the persona is retired (`undeclared`) and the
  proxy is a plain exit.

### Plain exits

A declared entry without a country carries no persona and never reads any
site as a person, so level 0 prefers it: a site whose plain traffic has no
exit yet gets one of the usable plain exits (a draw seeded by the site, kept
for the site from then on), and sitemaps at level 0 go the same way. Only when
the pool has none does a site's level 0 leave by its scout's address (spec
§25). An entry that is down, or not probed yet, is one the pool has: with no
other, a site without an exit waits for it. So take an entry that is dead for
good off the list. While a site's plain exit cannot carry traffic its level 0
waits or is refused (`plain_exit_unavailable`), never sent from another address. An
operator who wants level 0 at scale dedicates a few entries without a country
to it.

**Do not give a plain exit a country later; add a new entry instead.** The
sites it served at level 0 know its address as a program's, so the persona
it gets never reads them, for good, and neither does one on an entry with
the same `id` (`host:port` when you give none), or with the same exit
address, added later. The
pool's other personas read them. With no other, a fetch ends with the
reason `known_as_plain_exit`, a session for the site is
`409 no_matching_persona`, and one opened before is `409
session_persona_conflict` (`egress.plain_exit`). The persona is not the
site's scout either, so in a pool without another plain exit such a site
needs two other personas, one to scout and one to read: with one, level 0
of it answers `plain_exit_unavailable`. Every other site is read as
usual. The event `plain_exit_released` says how many sites chose another
exit; `kept_from` of the proxy in `GET /v1/admin/proxies`, and
`kage persona show`, name the sites the persona never reads.

**The other way round costs less, and is not free either.** An entry that
loses its country becomes a plain exit, and its persona is retired. It is
never the exit of a site that persona, or one before it, ever read; those
sites take another exit, wait for one that is down, or, where the pool has no
other, take their scout's address.

What this rule cannot know (F74):

- What an exit did under a release before 3.0.0 left no record: the database
  of that time is not taken over.
- An entry that was taken out and put back is recognised by its `id` and by
  the exit address. After `proxies.provider` changed, only the address is
  left, unless the new list names the same proxy: that one keeps its row, and
  what the sites know of it and of the entry's earlier rows.
- For an entry that loses its country, the address its persona had last
  counts, not every address the vendor gave it before.
- A browser follows a redirect before anybody can tell where it leads: a
  page may take a persona to a site that knows its address as an exit's.
- When an entry changes its role, a level 0 request that is already on its
  way and one of the new persona's can reach a site in the same moment.
- A persona whose turn at a site was given back counts as its reader, though
  it asked nothing. In a rare race a site loses its plain exit for that and
  gets another.

### The echo, and who sees the pool

A declared list has no echo of its own. Unless `proxies.health.echo_url`
names one, **every probe reads the public echo
`https://checkip.amazonaws.com/` through each proxy, so its operator sees
every proxy address on the probe's schedule** (5 min each), and the host's
own address is read from `https://api.ipify.org/` (another operator, so
nobody outside sees both the host and the pool; `proxies.health.host_ip_url`).
`kage config check` warns while the public echo is in force. The private
choice is the operator's own echo, `kage echo serve`
([fingerprint-echo.md](fingerprint-echo.md)), behind a DNS name and a
certificate: set `proxies.health.echo_url` (and `host_ip_url`, read from the
host) to it. The probe reads an address as plain text, or JSON with it
under `ip` (Kage's echo writes `peer`), with or without the port. A
certificate of your own authority is trusted once `http.ca_file` names
that authority ([levels-and-egress.md](levels-and-egress.md)): the probe's
clients add the file to their roots as the persona's do. When the echo
does not answer and `proxies.health.confirm_url` is read instead, the log
says so at `warn` ("the health echo did not answer; the probe reads the
confirmation echo", with the proxy and the failure): that echo, the
public one unless you set it too, then sees the proxy's address.

## First start

```bash
kage migrate
```

```bash
kage proxy list --sync
```

```bash
kage proxy health
```

`list --sync` adopts the provider's list: every proxy is `new`. `health`
probes every proxy once and prints the result, latency, exit address and
country; healthy proxies become `healthy`. It ends with how many answered
and how many did not (`4 checked: 3 live, 1 dead`; `live` and `dead` in the
JSON), the pool's line (`pool: 4 live, 3 usable …`, where `live` means not
retired) and the provider line. From then on `kage serve` keeps the pool by
itself. A declared list needs no API: `kage proxy health` on it says which
proxies are live and which are dead, from the echo.

Like the server's probes, `health` presents as the persona that lives behind
the proxy, with its stored browser and languages, and as
`proxies.health.profile` where none does. A persona without an http path
(every Chrome 155) cannot be presented: its proxy is probed as that profile
too, and the last lines say for how many that was so. In the JSON each result
has `probed_as`, `persona` or `profile`. When the personas cannot be read,
nothing is probed.

Next to the total latency, `health` shows how long the proxy took to open
the tunnel (`TUNNEL`: TCP to the proxy plus its CONNECT) and how long the
TLS handshake through it took (`TLS`). Every new connection a persona opens
pays the first two again, so a proxy with a slow tunnel is slow on every
first request to a host, however quickly it answers afterwards.

## Adding proxies

More proxies of the same provider need nothing of Kage: buy them at
Webshare and the next sync adopts them (every `proxies.sync_interval`,
10 min; `kage proxy list --sync` at once). Each arrives `new`, is probed,
becomes `healthy`, and the server makes it a persona of its own, drawn
under `personas.mix` from the country the proxy was observed in (or
declared in), which warms up over its first hours
([personas.md](personas.md)). Check the bandwidth budget first:
`bandwidth.monthly_cap_gb` is the plan's, not the pool's, and more personas
spend it faster.

With a declared list in a file, add the entries to the file; the next sync
takes them. A list in the variable needs a restart.

## States

```
new ──ok──▶ healthy ──failure──▶ degraded ──3 failures──▶ backoff ──expiry──▶ degraded
              ▲                      │
              └───────── ok ─────────┘
backoff ──3 cycles and 6 h of failing, or bad reputation──▶ replacing ──done──▶ retired
```

- `healthy` and `degraded` proxies are usable. `degraded` means a check
  failed, the country does not match, the reputation is bad, or the proxy
  leaves by an older proxy's address.
- A check fails only when both echoes fail through the proxy. When the
  confirmation echo is the echo in force (a declared list with the
  defaults), the confirmation is a second read on a fresh tunnel.
- `backoff` lasts 1 min, doubling with every cycle in a row up to 1 h, each
  jittered into its upper half. When it ends the proxy is `degraded` and is
  probed at once: one more failure sends it back.
- `kage proxy health` (or the admin probe) on a proxy in backoff is a look,
  not a cycle (F129): a probe that passes ends the backoff at once, one
  that fails is recorded and leaves the backoff's end and its count as they
  were. Probing a dead proxy again and again neither lengthens its outage
  nor brings its replacement nearer.
- A proxy is replaced only after three backoff cycles in a row **and** six
  hours of failing without a single passing check (`proxies.replace_after`),
  and only by a provider that offers replacement. A short outage never
  costs a replacement.
- When more than half of a pool of four or more fails at once, the failure
  counters freeze and `pool_outage_suspected` is raised: the cause is the
  host's network, the provider's gateway or the echo, not the addresses.
  The frozen proxies keep their state (`healthy` or `degraded` in `kage
  proxy list`), but every one whose latest probe failed carries nothing
  until a probe of it passes (F169): its persona is not ready, jobs are
  `paused` with `no_persona` and resume by themselves, a synchronous fetch
  is answered `no_persona` with `retry_at`, and `kage_proxy_state` counts
  the proxy as `backoff`, so `KagePoolUnavailable` fires when the whole
  pool is down (F151). The proxies whose latest probe passed go on
  carrying, and so does level 0 only through a site's exit whose latest
  probe passed: a site whose plain exit is held waits for it
  (`plain_exit_unavailable` with `retry_at`, F193), never sent from another
  address. Nothing to do but find the cause.
- An attempt through a proxy that cannot be reached fails within seconds
  (F159): the forwarder looks up a proxy's name within five seconds, connects
  within five seconds too (a proxy that drops the SYN, F197; the proxy's
  answer to a tunnel may take `forwarder.connect_timeout`), and refuses a
  proxy it could not reach at once for fifteen seconds, so that a browser's
  second try of the tunnel costs nothing. The pool's probes are not held by
  it.
- An attempt whose proxy takes the connection and never answers the tunnel
  (an `https` page) fails after `forwarder.connect_timeout` (20 s) as
  `proxy_failed`, and the proxy is probed at the health checker's next turn.
  Kage does not start when `http.connect_timeout` (25 s) is not longer than
  that: levels 0 and 1 would give up first and count the silence as the site's
  `timeout` (F517). Raise or lower both together. `http.timeout` (30 s), the
  limit of the whole attempt, is not checked: below `forwarder.connect_timeout`
  it has the same effect.

## Replacing a proxy

Automatic replacements and `kage proxy replace` share one budget:
`proxies.replacements_per_month` (5) per budget window. The window is the
provider's subscription term when the account reports one (Webshare counts
its own replacement quota per 30-day term, not per calendar month), else
the UTC calendar month; `kage proxy list --sync` names it ("replacements this
term (since 2026-09-21)"). Without `--sync` the command does not ask for the
account and counts by the calendar month, whatever the server goes by. The budget is checked in the database, so the
server and the CLI cannot overspend it together.

```bash
kage proxy replace <proxy-id>
```

The command asks Webshare for a proxy in the same country, waits until
Webshare is done (`--no-wait` returns at once and leaves the follow-up to the
server), and adopts the new address. It exits non-zero when the proxy was not
replaced, and says why:

| Message | What to do |
|---|---|
| this month's replacement budget is used up | Wait for the next month, or raise `proxies.replacements_per_month` for this one command: `KAGE__PROXIES__REPLACEMENTS_PER_MONTH=6 kage proxy replace <id>` |
| the provider's plan has no replacements left | Buy replacements at Webshare, or wait for the plan to renew |
| the provider has no proxy to offer in that country | Nothing is sent: Kage does not trade the pool's country mix for a faster replacement. Try later |
| the provider does not offer replacement | A declared list: edit the list. A proxy of a provider that is no longer configured: `kage proxy retire`. The host's own row: nobody replaces the host |
| the proxy is `replacing` or `retired` | A replacement is already under way, or done |
| the provider refused: ... | Webshare's own reason follows. One replacement runs at a time: wait for the pending one |

The replaced proxy is `retired` and its row stays as history. Its persona
is retired with it: one persona lives on one address and never moves to
another, so its profile is archived and deleted after
`personas.retention_days`, and its cookies and sessions end. The new
address arrives as `new` and gets a new persona that knows nothing of the
old one. A site therefore sees one household leave and another arrive,
never one browser change its address.

A proxy whose persona is a site's scout is that site's plain exit when the
pool has no plain exit of its own
([levels-and-egress.md](levels-and-egress.md#under-the-pool-egressmode-proxies)).
While the proxy is in backoff or being replaced, level 0 for those sites
is answered `plain_exit_unavailable` and never sent from another address;
after a replacement the site gets a new scout, and with it a new plain
exit.

## Changing the provider

Kage syncs the pool with one provider, the configured one. After you change
`proxies.provider` (or set a key that makes `auto` choose another one):

- **A proxy that both providers name keeps its persona.** It is the same
  proxy when the new list has it at the same host and port with the same
  login (a new password alone is no other proxy, unless several share the
  user name there, as behind some gateways). The first sync gives its row to the new provider, and the event
  `proxy_provider_changed` says so. Sites that knew it as a plain exit are
  still not read by its persona. When the new list declares another
  country or language for it, that is a corrected declaration, and it gets a
  new persona. A plain exit is not carried over to an entry with a country,
  nor the reverse: that is another use of the address, and the entry is a
  proxy of its own, which carries nothing while both leave by one address.
  A proxy that was in the pool twice before Kage did this stays so: the
  older row carries the traffic, and retiring it ends its persona, so
  `kage proxy retire` leaves it out unless you name its id.
- **The former provider's other proxies stay in use** with their personas,
  and nothing retires them by itself: a key that went missing for a day must
  not end your personas. Nothing syncs them either: a changed password does
  not reach them, and nobody replaces one that dies. `kage proxy list`, the
  log at start and `former_provider` in `GET /v1/admin/pool` say how many
  there are. When you no longer rent them, retire them.
- **A dead plain exit of the former provider** is still one the pool has: where
  no other works, level 0 waits (`plain_exit_unavailable`) until you retire it.
- A replacement the former provider was still working on is given up once
  another provider is configured; the proxy is back in `backoff`. With none
  configured it waits, since the provider may be back.

### Retiring what no list names

```bash
kage proxy retire
```

shows the live proxies that no list in force names: those of a former
provider, and those the configured provider's list no longer holds. With each
it shows the persona, the number of sites whose plain exit the proxy is
(`plain_exit_of` in `--json`), and the number of sites whose scout the persona
is (`scout_of`): level 0 of such a site leaves through the scout's proxy,
unless the site has a plain exit of its own. It changes nothing. Its last line
is the command that retires what it showed:

```bash
kage proxy retire --confirm 11
```

**This cannot be undone.** Each proxy's persona ends with it, with its
cookies and history; an address that comes back later gets a new one. The
number is the one you were shown: when another number of proxies would go,
nothing is changed. It is a count and no more: name the ids to retire exactly
those (`kage proxy retire <proxy-id> --confirm 1`), and the output says which
went.
A running server ends the personas at its next sweep
(`personas.sweep_interval`), and sites whose plain exit or scout went choose
another one. A server that was down ends them when it starts, also where no
provider is left, and deletes their profiles after `personas.retention_days`.

- **A plan or list cut by more than half**: no sync believes such a list
  (`provider_list_suspect`), and dead proxies in it can hold
  `pool_outage_suspected` for good. Check that the list is right, then retire
  the rest; the next sync believes it.
- **An empty list** looks like a mistake: nothing is shown unless you name
  the ids.
- **While the list cannot be read** nothing can be retired: it may name a
  former provider's proxies too, and those keep their personas.
- **Without a provider** every proxy of the pool is a former one's. A list
  file you named is a provider, even while it is empty.
- A proxy the list still names is refused, since the next sync would add it
  again with a new persona. Take it off the list instead.

## The host's own rows (`egress.mode: direct`)

Under `direct` each host persona (`egress.direct.personas`, 1 to 4) has a
row of its own in the pool so that it keeps its one "proxy" like any
persona: provider `host`, reference `host-1` to `host-4`, address
`host.invalid`, `healthy` from the start. `kage proxy list` shows them
beside the idle pool. Nothing is relayed to that address: the forwarder
sends the persona's traffic out of the host's own connection.

- A host row is never synced, probed, leak-checked, counted in the outage
  share or the capacity, or replaced: `kage proxy replace` answers that
  the provider does not offer replacement.
- Its place follows the same rule as a declared list's entry. Declared
  values win: `egress.direct.country`, `locale` and `timezone`, written on
  the row at every start; a lookup of the host's own address
  (`proxies.health.host_ip_url`, by default `https://api.ipify.org/`, and
  `proxies.health.geo_url`, read directly, at start and once per
  `proxies.health.geo_interval`) then only verifies them, two that disagree
  in a row being `geo_mismatch`. Without a declared country the lookup
  places the rows. A declaration changed between two starts is corrected
  as a list's entry is.
- The pool's leak flag (`egress_unsafe`) and the bandwidth budget do not
  hold the host's connection.
- When the mode goes back to `proxies`, the host's rows are retired at
  the next start, with their personas (`egress_mode`).

## Alerts

Alerts are logged and stored in `health_events`, for
`server.audit_retention_days` (400) and never less than the budget's term or
`personas.upgrade_backup_days` (F595). In the log a proxy is named
by its id; its host, port and exit address are `[redacted]` at `info` and
above and in full at `debug` (F153), since a log may be public. Each is raised once per
episode, not once per check. What is standing is kept in memory, so a
restart, and a `kage proxy` command, raise a still-standing alert once more.

| Alert | Severity | Meaning and action |
|---|---|---|
| `egress_unsafe` | critical | A proxy let the host's own address through. See the next section |
| `proxy_leak` | critical | The proxy it happened on; it is parked in backoff |
| `pool_outage_suspected` | critical | More than half of the pool fails at once. Check the host's network, the provider's status, and the echo endpoints. Counters are frozen; nothing is replaced |
| `provider_list_suspect` | critical | The provider's list came back empty or shorter than half the pool, or the declared list is empty. Nothing was retired. Check the account, or the file. Where the list is right, `kage proxy retire` shows what it no longer names and retires it |
| `replacement_budget_exhausted` | critical | A proxy qualifies for replacement but the monthly budget, or the plan's quota, is used up. It stays in backoff and recovers by itself if the address comes back |
| `replacement_failed` | warning | A replacement was refused, failed at the provider, or left no trace: its request had no answer (Kage was stopped at that moment, or the connection broke), and 5 minutes later the provider's log of replaced proxies does not name the proxy. The proxy is back in backoff and the budget slot is free. A provider that was only slow may still replace it: the next sync then retires the proxy and says that the provider replaced it. Kage asks again by itself, after a minute at first and at most once an hour in the end (`proxies.backoff_base`, `proxies.backoff_cap`), and the alert is not repeated until the proxy has answered or was replaced (F657). Also raised when a replacement has been pending at the provider for over an hour; that one is still waited for |
| `pool_capacity_low` | warning | A quarter or more of the pool is in backoff or being replaced, as `kage_proxy_state` counts it. Said once until fewer are: a dead proxy whose backoff ran out still counts until a probe passes (F653) |
| `proxy_geo_mismatch` | warning | Two geo lookups in a row place the exit address in another country than the provider states or the operator declared. The proxy stays usable, `degraded`. A Webshare persona goes by the observed country; a declared one keeps its declaration (see "Verification by the lookup") |
| `proxy_exit_shared` | warning | A proxy's probe saw the exit address of an older proxy: two personas would share one address (decision D6). The later proxy carries nothing, neither a persona nor level 0, until it leaves by an address of its own, and `kage_proxy_state` counts it as `backoff` meanwhile (F195): fix the list. Only the latest probes of proxies that answer are compared: a dead proxy's address from before its outage is nobody's (F177), and an older proxy is probed again before the later one is marked, since the addresses may have moved (F651) |
| `proxy_reputation_bad` | warning | AbuseIPDB scored the address at or above `reputation.bad_score` twice in a row. It is replaced when the provider and the budget allow, else it stays usable as `degraded` |
| `reputation_usage_type_suspicious` | warning | AbuseIPDB classifies a residential address as data center or hosting space. Never replaced automatically: decide, and use `kage proxy replace` |
| `provider_replaced_proxy` | warning (info for a reason `webshare.accepted_auto_replace` covers) | Webshare replaced a proxy by itself. Switch its automatic replacement off, unless the reason is an accepted one |
| `provider_auto_replace_enabled` | warning | One of Webshare's automatic replacement settings is on |
| `provider_account` | warning | The subscription is paused or throttled, or the plan has no replacements left |
| `provider_sync_failed` | warning | The provider's list could not be read. The pool keeps what it has |
| `static_list_invalid` | warning | The declared list's file changed and does not parse, or cannot be read (it is gone, or its rights changed); the last good list stays in force. The alert names the entry and the rule, or why the file cannot be read |
| `host_ip_unknown` | warning | The host's own address could not be read, so the leak check cannot run |

Events that are no alert: `replacement_unsupported` (info: a proxy
qualifies for a replacement its provider does not offer),
`proxy_declaration_changed` (info: a host row took another declared
place), `plain_exit_released` (warning: a plain exit was given a country;
its sites choose another exit, and its persona never reads them), `proxy_updated` (info: the list changed
credentials, country, locale, zone or city), `proxy_provider_changed`
(info: a former provider's proxy is on the new one's list and went over to
it, with its persona).

## A leak: `egress_unsafe`

A probe that sees the host's own address as the exit address means requests
through that proxy left the host directly. That is a fault on the path, not
in one address, so one leak makes the whole pool unsafe: the scheduler must
not dispatch anything while the flag is set.

```bash
kage proxy egress
```

lists the proxies with a leak on record. Find the cause first: a proxy
variable in the environment, a network change on the host, a provider-side
routing change. Then either probe the proxy again,

```bash
kage proxy health --id <proxy-id>
```

which clears the flag when the exit address is distinct again, or, when the
proxy is gone and cannot be probed (a retired one is refused), clear it by
hand:

```bash
kage proxy egress --clear
```

Retiring or replacing the proxy does not clear the flag. A leak never counts
toward a replacement.

## Credentials at rest

Proxy user names and passwords are stored encrypted (XChaCha20-Poly1305)
under `KAGE__SECRETS__MASTER_KEY`: 32 random bytes written as 64 hexadecimal
characters. `just setup` generates one; `openssl rand -hex 32` does too.

- `kage proxy list` never shows a credential. `--reveal-username` decrypts
  and shows the user name, and writes an audit event; a proxy without a
  login shows `(no login)`, `null` in `--json`.
- **Rotating the master key:** set the new key and restart. The stored
  credentials no longer open, so no proxy can be probed or used until the
  next sync with the provider (at start, or `kage proxy list --sync`), which
  seals the provider's credentials again under the new key. With a declared
  list the list itself is the source.
- **Losing the master key** is the same procedure: the provider, or the
  list, still has the credentials.

## What the health checks contact

| Endpoint | Key | Default | Seen from | How often |
|---|---|---|---|---|
| reachability echo | `proxies.health.echo_url` | Webshare: `https://ipv4.webshare.io/`; a declared list: `https://checkip.amazonaws.com/` | each proxy | every probe |
| confirmation echo | `proxies.health.confirm_url` | `https://checkip.amazonaws.com/` | a proxy whose first echo failed | once before a failure counts |
| geo lookup | `proxies.health.geo_url` | `https://ipinfo.io/json` | each proxy | first check, exit address change, once a day |

Webshare's echo belongs to the provider, who sees every connection anyway,
so its probes add no observer. A declared list's probes show every proxy
address to the public echo's operator (above, "The echo, and who sees the
pool"). Probes present the TLS, HTTP/2 and header fingerprint of the
persona behind the proxy, or of `proxies.health.profile` (the newest
Chrome profile of the pinned wreq-util) while it has none. Under `direct`
the pool is not probed at all, and every request leaves from the host. No
health traffic ever goes to a target site.

## What leaves from the host's own address

Under `egress.mode: proxies` (the default) no request to a site does: no
page, asset, sitemap or redirect, at any level. These are the
only requests to **outside services** that do, and the list is closed: it
grows only by the owner's word ([ADR 0023](../adr/0023-what-leaves-from-the-hosts-own-address.md)).

| Request | Setting | Goes to | When |
|---|---|---|---|
| webhook | `webhooks.allowed_origins` | the receivers you list there; none by default | an event of a job that names a receiver ([api.md](api.md#webhooks)) |
| lookup of the host's address | `proxies.health.host_ip_url` | Webshare: `https://ipv4.webshare.io/`; a list, and always under `direct`: `https://api.ipify.org/` | start, then hourly; under `direct` start, then once per `geo_interval` |
| the proxy provider's API | `webshare.base_url` | `https://proxy.webshare.io/api/`, only with a key | every `proxies.sync_interval`, for the account and the traffic counts, and for a replacement |
| the proxy provider's list | `list_url.sources` | the https URLs you wrote there | every `proxies.sync_interval` and `kage proxy list --sync` |
| reputation | `reputation.base_url` | `https://api.abuseipdb.com/` | once a day per proxy, only with a key |

Each of them learns your server's address; besides your own webhook
receivers, none learns which sites Kage reads.

The other requests that leave from it go to **services of your own**, at the
addresses you configure:

| Service | Setting | What it gets |
|---|---|---|
| the sidecars | `sidecar.chromium_url`, `sidecar.firefox_url` | the pages to load |
| the database | `database.url` | everything Kage stores |
| the trace collector, off unless you name one | `telemetry.otlp_endpoint`, and `SIDECAR_OTLP_ENDPOINT` for a sidecar's own spans | the times and outcomes of every request, with the host names of the sites; no path, header, credential or proxy ([observability.md](observability.md)) |

The collector's address may lie outside your network: then its operator
learns which sites you read and when. Keep it on your own, as the shipped
`observability` profile does. With `security.resolve_on_host` on, the server
also looks up the names of the sites at its DNS resolver; it asks the sites
themselves nothing.

Under `egress.mode: direct` everything leaves from the host, the lookup of
its place too (`proxies.health.geo_url`, `https://ipinfo.io/json`; start,
then once per `geo_interval`: the place of the host's personas).

## The live check

```bash
KAGE_LIVE=1 KAGE__WEBSHARE__API_KEY=... KAGE__SECRETS__MASTER_KEY=... just test-live
```

starts a throwaway Postgres, syncs the real proxy list and probes every
proxy once. It passes when every proxy answers with a latency and a country.
It contacts only the endpoints of "What the health checks contact", the
lookup of the host's address and the provider's API. Set
`KAGE_LIVE_EXPECT_PROXIES` when the plan does not have 20 proxies.
