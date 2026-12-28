# Fetching: the scheduler, the forwarder and the bandwidth budget

What happens between a fetch order and the wire since M7 (spec §3.2, §7.5,
§8, §10.6, §11, §12), and what an operator can see and change.

## One request by hand

```bash
docker compose --file deploy/compose.yaml exec kage \
    kage fetch https://example.org/page --level 3
```

`kage fetch <url> --level N` runs one request through the whole pipeline
in its own process: the domain policy, the scheduler, a persona (none at
level 0), its path, the classifier, and the store. It prints the outcome,
the attempts (path, persona or, at level 0, the exit, outcome, status,
time), the pacing that applied, cookies handed over and the bytes
relayed; `--json` prints one document, with the level and the behavior
the browser reports having performed. It exits non-zero unless the page
was fetched. The request, its attempts and its result are stored like any
other, and the command is in the audit log.
A URL with a user name or a password in it is refused before anything is
opened or stored, and the message does not repeat it, as the API refuses
it (`invalid_url`).

| Option | What |
|---|---|
| `--level 0\|1\|2\|3` | Required: the camouflage level ([levels-and-egress.md](levels-and-egress.md)). 0 a plain HTTP client that says it is Kage, 1 a persona's http client, 2 a persona's browser that loads the page and leaves, 3 a persona's browser as a person. A level below the site's `min_level` is refused (`level_below_policy`), never raised; nothing escalates. `--render` is gone and refused. |
| `--persona <id>` | Only this persona. A pinned persona that is blocked is not replaced. Refused at level 0. |
| `--engine chromium\|firefox` | Only personas on this engine. Refused at level 0. |
| `--timeout 45s` | Longest one attempt may take (default 60 s in the browser, 30 s over http; at least 15 s at level 2 and 3 and 1 s at 0 and 1, at most 300 s, as `timeout_ms` of the API: anything else is refused before anything starts, never cut). A browser attempt includes the time the persona spends on the page. |
| `--retries N` | Retries after the first attempt, instead of the policy's. |
| `--pacing <profile>` | A pacing profile instead of the policy's, unless the policy locks pacing. Refused at level 0, which has no persona to pace. |
| `-o`, `--output FILE` | Write the document there. Whether the file can be written is checked before a site is asked; the result is shown before the file is written, so a write that fails still leaves what was fetched on the screen. A fetch that did not get the page writes nothing: the file keeps what an earlier one put there. In the `kage` container the root file system is read-only: name a file on a volume. |
| `--extract` | Also read what the page says from the document that was fetched (`docs/runbooks/api.md`, "What a page says"): the title, the words of the main content and the links in a sentence, everything under `extract` with `--json`. Nothing is extracted from a page that was not fetched or from a response that is no HTML document. |
| `--cache-ttl 10m` | For how long the result may be answered from the response cache; `0s` is never; left out, the site's policy decides (`cache.ttl`). Longer than results of the site are served for is refused, not cut. |
| `--config FILE` | The configuration file, as for every `kage` command. Left out, the file `KAGE_CONFIG` names, else `./kage.yaml` when there is one. |

What the two return is shown like everything else. `cache:` says
whether the answer came from the cache and when its page was fetched, or
that the page was fetched now and is kept. `extract:` is the sentence
above. With `--json` they are `cached`, `cached_at`, `cache_ttl_s` and
`extract`.

The cache of the command line is its own: no API key is answered from an
entry the command wrote, and the command is answered from no key's. A
fetch that may fill it keeps its document in the artifact store (the DOM
of a browser attempt, the body of an http one), because an answer from
the cache can only return what was stored: `--output` then writes the
stored document, and the answer has no attempt and relayed nothing.
`--extract`, `--level`, `--persona` and `--engine` are part of an entry's
key (a page fetched at one level never answers a request at another); the
timeout, the retries and the pacing are not. Entries of 1.x
are never served, nor are those of 2.2 or older after an upgrade to the
release after it: the key is at version 4 there.

Ctrl-C ends the request, which stays in the store as `provider_error` with
the reason `interrupted` (`shutting_down` when it still waited for a
persona), and writes the audit event. At levels 2 and 3 the command then
waits for its browser: a page
that is still loading ends soon, one the persona is reading ends with its
dwell, and the browser is closed after that. A second Ctrl-C leaves at once
with exit code 130; the sidecar then closes the browser when it was idle for
`SIDECAR_CONTEXT_IDLE_MS`, and until then other fetches of that persona end
with `context_conflict` (F675).

The command shares the store with the server, so cooldowns, daily caps,
breakers, the leak flag and the bandwidth budget hold for it. It does not
share the server's memory: its pace is its own (one request has none), and
a persona whose browser the server holds open at that moment cannot be
opened by the command (`context_conflict`); another persona then takes the
request. Never point it at a site you would not send the server to: it is
a real visit by a real persona, or at level 0 a request from the site's
plain exit.

In this release only Firefox personas have an http path: Camoufox 156
has Kage's own profile `firefox_156`, while Chrome 155 has none (ADR
0017). `--level 1` is therefore served by a Firefox persona, and with
`--engine chromium`, or for a site whose policy allows only Chromium, it
is refused before anything starts (`level_unavailable`). With
`--persona` naming a Chrome persona, or where every persona that matches
is Chrome's, it ends with the reason `level_unavailable`, not
`no_persona`.

## What a request is answered with when nothing was attempted

The outcome is `provider_error` and the reason says why:

| Reason | Meaning | What to do |
|---|---|---|
| `egress_unsafe` | A proxy showed the host's own address. Nothing is fetched and the forwarder relays nothing. | `docs/runbooks/proxies.md`, "A leak". |
| `bandwidth_exhausted` | The bandwidth budget of the term is used up and `bandwidth.hard_stop` is on. | Below. |
| `domain_paused` | The domain's circuit breaker is open; the answer names when to ask again. | Below. |
| `no_persona` | No persona can serve the request: none is ready, none matches the engines of the policy and the request and the countries of the policy (the request's `countries` are a wish), or none has an http path for level 1 (level 1 where every persona that matches is browser-only ends with `level_unavailable` instead). When one would match but none is ready (every proxy in backoff, the personas cooling), `retry_at` is the moment the first backoff of such a persona's proxy ends, else a minute on when nobody knows (a warm-up, a proxy held by a suspected outage), and a job's page waits instead of failing (F107, F156). The same while a proxy has still to get a persona that would match (F659): a minute on. A `POST /v1/fetch` is also told so at once when every persona that may read for it cools on the site or has reached its daily cap there until after `scheduler.sync_wall_time`: `retry_at` is when the first of them may read again, and no page was asked of the site (F285). A job's retry that may not have the personas that tried its page waits for one of them to end its visit (the site's one visitor under `domain_concurrency: 1`), which the site's other pages of the job make longer: it waits by itself, the site's other pages go on to that visitor, and it is asked again early when a page of the site, in a crawl of the retry's own place, says the visit may be over (a persona that did not try the retry read it successfully, or one that tried it was blocked on it or failed at its proxy, in that page's attempts since it was last sent). A page that stopped at a redirect to a site its persona scouts (`redirect_scout`) waits by itself too. A job that keeps its site busy past its `deadline` fails the retry `expired: …` (F240). | `kage persona list`, `kage proxy list`. Send work that may wait as a job. |
| `session_persona_conflict` | The persona of the request's session is the scout of a site the request reaches ([api.md](api.md#a-sites-scout)): it became it after the request was accepted, or a redirect at level 1 led to its site. Or a redirect led to a site that knows the persona's address as a plain exit ([proxies.md](proxies.md#plain-exits)). It reads nothing there, and nothing was asked of that site. After a redirect the request's own address had been asked, with its `body` where it had one. A waiting `POST /v1/fetch` answers `409 session_persona_conflict` (`site.scout`, or `egress.plain_exit`) instead; a job's item has it as its `error`. | Open another session for the site, with its `domain`. |
| `plain_exit_unavailable` | Level 0 under the pool: the site's one plain exit (one of the pool's own plain exits, else its scout's proxy) cannot carry traffic now, the pool has plain exits of its own and none is usable, or nobody may scout the site. Nothing is sent from another address; `retry_at` says when to ask again, and a job's page waits. | [levels-and-egress.md](levels-and-egress.md#under-the-pool-egressmode-proxies). |
| `server_errors` | The site paused itself: server errors in a row (its own 5xx and timeouts, at any level, §8.3) started the domain's pause, and the pause ends after the request would have waited (a job: after its item's wait; a `POST /v1/fetch` waits its wall time and is then carried on as a job, [api.md](api.md#when-a-fetch-takes-longer-than-the-server-waits)). `retry_at` (a job's `paused.until`) is the end of the pause. Nothing of Kage's is wrong. | Wait, or look at the site. Nothing to change in `kage persona list` or in `policies/domains.yaml`. |
| `level_unavailable` | Level 1, and every persona that may serve the request (the one it is pinned to, or each one of the engines and countries it allows) has no http path: a Chrome persona, since Chrome 155 has no verified http profile (ADR 0017), or one of a newer browser than `engines.<engine>.browser_major` names (ADR 0024). Never asked again: waiting changes nothing. | Allow a Firefox persona, or name level 2 or 3. |
| `known_as_plain_exit` | The site knows the address of every persona that may serve the request as a plain exit: it served the site at level 0 before its entry was given a country, or another exit at the same address did at any time, and no persona on it ever reads the site. Never asked again: waiting changes nothing. | Add a proxy with an address of its own, or allow the engines and countries of another persona. [proxies.md](proxies.md#plain-exits). |
| `store` | The database could not be written when the page was to be asked for (it was away, or a table was locked for longer than a statement may take): what is not counted does not leave, and nothing was asked of the site. A job's page waits. | Ask again at `retry_at`. If it stays so, look at the database for a lock that is held. A full disk is not told so: the refusal is `no_persona` without a `retry_at`. |
| `sidecar_unreachable`, `sidecar_error`, `context_limit`, `store_unavailable` | Something of Kage's own failed under an attempt, which was tried again until none was left: the sidecar did not answer, or failed; every place for a browser in it was taken; the database could not be reached for the persona's proxy or cookies. | `/readyz`, and the logs of the sidecar and of Postgres. |
| `shutting_down` | The server is stopping, or `kage fetch` was told to stop: the request waited for a persona when the signal came, and nothing was asked of the site. | Ask again when it is back. |

A result that is `ok` can carry one reason: `download`, a page the
browser answered by saving a file (a link to a file, or a typed address
answered with `Content-Disposition: attachment`). The site answered;
there is no page and nothing to extract, nobody else asks for it,
and a crawl's reader stays on the page the link stands on. The file is the
result's body: `artifacts.raw_body` has its bytes with `include: ["dom"]`
or `["raw"]` (`raw_body` too when it is text), up to `max_body_bytes` and
`truncated: true` past it; `download.file_name` is the name the browser
would save it under: the site's, or the last part of its address where the
site gives none. It is text and no path: name a file of your own when you
save it. It is the browser's own download, asked for once. Where the file
did not come, `missing` says why (a flow returns no file at all: fetch its address):
`download_held` is one the browser waits for a person to allow. A file that
is not whole when the time is over ends the attempt as `timeout`, and one
that breaks off as `navigation_failed` (at levels 0 and 1 a body that breaks
off is `connection_failed`): raise `timeout_ms`,
or lower `max_body_bytes` when its beginning is enough.

`missing` lists whatever `include` asked for that a result does not have
though the site answered: a flow's final PDF the browser could not print is
`{ "what": "pdf", "reason": "print_unavailable" }`, and the sidecar's log
has the details. Ask again; such a result is not kept in the cache. It
does not help where `capture_notes` names the page itself: an image of its
print that did not come (F345), or a page that keeps the keys of the print
for itself. A `204` is
`ok` with its status at every level, and so is a `304` the browser kept
no page for, and the answer to a `HEAD`: nothing is judged of a document
there is none of, and none is ever a block.
A part Kage could not store, because its artifacts volume is full or cannot
be written, is `not_kept`: the page is `ok` and lacks that part, and the log
of `kage` or of the sidecar says why. Make room, then ask again.
`{ "what": "extract" }` is a page whose document could not be read: in the
browser, or, as `unreadable` with a warning in the log of `kage`, inside Kage.
`aborted` is a page the browser broke off for another reason (a page that
closed, an entry that found no link).

An attempt can end with a reason too, when it was not the site that
ended it: `proxy_failed`, `proxy_refused`, `forwarder_refused`, `persona_gone`,
`too_many_redirects`, `cors_refused` (a `fetch` or `xhr` the site does not
let its page send to another origin: not tried again), `redirect_denied`,
`redirect_scout` (an attempt of level 1 that
stopped at a redirect to a site whose scout its persona is: another
persona makes it), `tab_closed` and `browser_ended` (a flow whose tab went
away before it was done, `docs/runbooks/api.md`), `flow_not_permitted` (a
flow that was not let act in time, there too),
`answer_too_large` (a browser captured more than the 128 MiB Kage reads of
it: not tried again, `docs/runbooks/api.md` says what to ask for less of),
`invalid_selector` (the browser takes `wait.selector`, or a flow step's
`selector`, for no CSS: no site was asked, and it is not tried again),
`timeout`, and `interrupted`. `redirect_scout` spends no retry, and is not
the trial of a half-open breaker: the site's answer, a redirect, says nothing
of its health. A `POST` stopped so is never sent again: it ends with that
reason, and its caller sends it. `proxy_failed` counts nothing against the
site: no pause after server errors, no
breaker. A browser reports a plain `http://` page whose proxy is down as
if the site did not answer (`navigation_failed`); the forwarder knows
better, and such an attempt is `proxy_failed` too (F108). Only a proxy
that could not be reached, did not answer or refused the provider's
credential counts, and only for the attempt's own page: a third party's
host the page loads from remains the site's. With a `timeout_ms` of less than
`forwarder.connect_timeout` (20 s), and for a plain `http://` page, the time
can be up before Kage knows whether the proxy or the site is silent: that is
`timeout`, the site's, and the proxy is probed at the health checker's next
turn (F569). After a `proxy_failed` the persona leaves its visit
and, for five minutes or until an attempt of it is answered, is set aside
for a persona that could start before then (not for one cooling for
hours); its proxy is probed at the health checker's next turn, and a
healthy probe does not end the five minutes.

`proxy_refused` is a proxy that answered the tunnel to the attempt's own
page with a `4xx` other than `407` (a provider's `403` for a target it
will not carry): the proxy works, the site was asked nothing, and nothing
is counted against either (no pause, no breaker, no cooldown, no setting
aside, no probe); the attempt is not tried again, since every proxy of
the provider refuses alike (F189). The same holds for a redirect hop of
the attempt, at level 0 and level 1 as in a browser. A `5xx` to the tunnel is no refusal
but a target the exit could not reach. See [proxies.md](proxies.md#a-provider-that-refuses-a-target).
A plain `http://` page refused the same way comes back as an empty error
answer, which the forwarder cannot tell from the site's own: a browser
shows its own page for it and the attempt is `navigation_failed` (with
the `status` the browser saw), nobody's block. Over `https` such an empty
answer can only be the site's: a `403` or `429` is its block, and any
other `4xx` is `ok` with its status, asked of nobody else (QA round three,
browser-02). A `4xx` that is a file (`Content-Disposition: attachment`, or a
type no browser shows, with a `Content-Length` above 0) is the site's as well, over plain `http://` too: no
browser saves or shows it, so the result has its status and no document
(F704). One whose page broke off half way is no empty answer: it is
`navigation_failed`, as any other page that did (F621). A proxy that took a plain `http://` request and ended the
connection without an answer cannot be told from the site either: at levels 0
and 1 the attempt is `connection_failed`, with a server error's courtesy, and
the pool is not told. The next connection to a proxy that is down is
`proxy_failed`.

What ends a page inside a tunnel the proxy opened is the site's (F170):
a certificate the client refuses, a handshake the site breaks off, and a
site's own `407` over `https`, which Firefox reports as a proxy error and
Chrome refuses as a failed navigation. The forwarder notes every tunnel it
opens; an attempt the client named `proxy_failed` whose own tunnel was
open is `navigation_failed` (a browser's page) or `connection_failed` (the
http path), with a server error's courtesy, and the pool is not told. At
level 0 a site's `407` over `https` is `ok` with the status, like any
`4xx` other than `403` and `429`.

`forwarder_refused` is Kage's own forwarder refusing the credential the
persona's client presented (a token that is not the persona's, an old
one say): the site was asked nothing and the proxy neither, nothing is
counted against either, and the attempt is tried again (F211). The
forwarder logs each such refusal at `info` with the persona it names; one
that keeps coming is a bug or a client that kept an old credential.

`persona_gone` is a persona that was retired or began to cool before its page
was asked for, or that lost its proxy (`proxy_backoff`, or retired with it)
while the page was under way: the forwarder relays no new connection of it.
Nothing is counted against the site or the proxy, and the attempt is tried
again with another persona. A page whose own document had come by then ends
as it is, without what the persona could not load any more. A persona that an
operator retires or regenerates ends its page as if nothing had happened
(F674), and so does one that begins to cool until a self-test passes (F682).

`store_unavailable` is an attempt for which the database did not say which
proxy the persona leaves by, or did not give its cookies. Nothing is counted
against the site or the proxy, and the attempt is tried again. Before 3.0.1 it
was `proxy_failed` where the database went away between the start of the
attempt and its connection.

`redirect_denied` is a page of a crawl whose redirect led to an address a
`deny` pattern of the crawl names (`final_url` says which): nothing of it
is kept.

A browser follows a redirect before anybody can say where it leads. When
it takes a persona to a page of a site whose scout that
persona is, in a flow too, the persona has read the site and is its scout
no more: the scheduler logs it at `warn` ("a redirect led a site's
scout to one of its pages"), with the site and the persona, and the
site gets another scout when it needs one. Where the site's level 0 traffic
leaves by its scout's proxy (spec §25), it leaves by the new one's from then
on. A few such lines are the web as it is; many for one site mean that its
pages redirect to another site of the same owner, which then wants a policy of
its own.

What a browser's page went through is the list of its tab's documents
(`documents` of the sidecar's page result): each
redirect's hop, each page a script, a `meta` refresh or a form sent the
tab to, and the one the page was read from. An address a page's script
only wrote into the address bar (`history.pushState`) asked for nothing
and is not judged, with two exceptions, where a single-page site that
moves its address to a path the crawl denies is refused: a list that was
cut (`documents_truncated`: more than 64 documents, an address of more
than 8192 characters, a page that did not say which document it is, or one
that moved on while it was read) may leave that address out (a page that
moved on more than 64 times while it was read is `ssrf_denied`, since nobody
can say which document was read, and so is one whose tab waits for an
address of more than 8192 characters or was sent to a file at one); and a job's
page that is taken up again is judged by the address its last attempt
stored, which does not say who wrote it. An address the tab was sent to
and that never answered (`documents_unanswered`: still under way, broken
off by the page, or a host that refused the connection) is judged by
`deny` too. A
crawl whose log says at `debug` that a page "is not gone back to" typed
the next address: going back would have asked the site for one that may
not be read. It types the next address as well after a page that took a
second attempt in a browser or was put off after its first, since the tab
then holds a page nobody looked at.

`too_many_redirects` is a chain longer than `http.max_redirects` (10): the
same at every level and in both engines, not tried again, nothing of it
kept (F181). A URL whose port is one the browsers refuse to connect to
(25, 110, 6667, …) is `422 ssrf_denied` at every level, and a redirect to
one ends `ssrf_denied` (the security review's G3).

A page's text is read as a browser reads it (spec §9, F160, F172): its
`<meta charset>` as Chrome's tokenizer finds it (never one written inside a
script) and late in a long head, and an undeclared page in the legacy
encoding a browser's detector names. An undeclared UTF-8 page reads as
the mojibake both browsers show: a site that relies on UTF-8 detection
gets what a person sees at levels 2 and 3, at level 0 as well.

## Stopping the server

`docker compose --file deploy/compose.yaml stop kage` (or a `SIGTERM`) does three things at once:
`/readyz` answers `503`, the scheduler grants nothing more (a request that
waited for a persona is answered `provider_error` with `shutting_down`,
an item of a job is given back; a fetch or a job sent after the signal
is `503 unavailable` and nothing of it is kept), and the server waits for the pages that
are being read, for at most `jobs.wind_down` (150 s). A page under the
shipped behavior takes one to two minutes, so a stop takes that long
while one is open and no time when none is.

- A page that ends inside the wait is stored like any other: one attempt,
  the site asked once. Its job goes on after the restart with the next
  page.
- A page that is still being read when the wait is over is cut. Its
  attempt is on the record with the outcome `provider_error` and the
  reason `interrupted`; it cools no persona and counts on no breaker. The
  request is taken up again after the restart (a job's, a carried
  fetch's) and counts that attempt against its retries, so the site sees
  that page twice, perhaps from the same persona. A flow that had only read is taken up from its first step,
  and its sites see the earlier pages again as well. One that had clicked,
  typed, pressed a key or selected is not run again: it ends with the reason
  `flow_acted`. A flow in a session has no retries: cut so, it ends with
  `interrupted`, whether it had acted or not. A fetch whose caller still
  waited ends with it. A `POST` is not sent again unless its request gave
  `max_retries`: it ends with `post_not_repeated`
  ([api.md](api.md#what-only-the-http-path-sends)).
- Then every browser is closed. A page that was cut ends with its browser,
  and none stays open until the sidecar's idle limit.
- `jobs.wind_down: 0s` is a stop that waits for nothing: every page under
  way is cut and written down.
- Docker kills a container that has not stopped after
  `stop_grace_period`; `deploy/compose.yaml` gives `kage` 200 s, which is
  `jobs.wind_down` and 50 s. Raise both together. A killed process writes
  nothing: its pages are fetched again when `jobs.lease` (1 min) has run
  out, and nothing says they had been asked for. A flow starts again at its
  first step, unless it had acted: that was written down before it did, and
  it ends with `flow_acted`. The same is written down of a `POST`, which ends
  with `post_not_repeated`. A job this happens to five times with none of its
  items ended in between is ended as `worker_lost` ([api.md](api.md), "A job
  that waits").

The log says what happened: `the server stops: the pages that are being
read are finished first` with their number, and a warning with the number
that was cut.

## Upgrading Kage

A release may bring migrations of the database. The `migrate` service
applies them before `kage` starts, and a release never runs on a database
that a newer one migrated: the way back is a backup taken before the
upgrade (QA round three, ops-03).

**With an override file, every command here names both files**:
`docker compose --file deploy/compose.yaml --file
deploy/compose.override.yaml ...` ([first-start.md](first-start.md)). One
that names only `compose.yaml`, as they are written here, starts Kage
without your settings and without a policy directory of your own. With the
observability profile, name `--file deploy/compose.observability.yaml
--profile observability` in each of them too.

1. Read the release's notes in `CHANGELOG.md`; from a release before 3.0.0,
   read "Upgrading from 2.x" below too. Then check out the new tag and
   build its images. Kage goes on serving meanwhile:

   ```bash
   git checkout <new tag>
   docker compose --file deploy/compose.yaml build
   ```

   With the published images, set `KAGE_IMAGE` and
   `KAGE_BROWSER_CHROMIUM_IMAGE` to the digests of the tag's GitHub
   release, in `deploy/.env` or the environment (git refuses the checkout
   over a `compose.yaml` you edited). Build the Firefox sidecar alone,
   which is not published
   ([ADR 0008](../adr/0008-agpl-ua-parser-js-in-firefox-engine.md)):

   ```bash
   docker compose --file deploy/compose.yaml build browser-firefox
   ```

2. Stop Kage (above), and back up the database while nothing writes to
   it:

   ```bash
   docker compose --file deploy/compose.yaml exec -T postgres pg_dump --username kage --format custom kage > kage-before-upgrade.dump
   ```

   The browser profiles and the stored pages (the volumes `personas` and
   `artifacts`, `<project>_personas` and `<project>_artifacts` in
   `docker volume ls`) are not touched by a migration; copy them too for
   the same moment in time. With the server and the sidecars stopped, and
   `<image>` the Postgres image that `compose.yaml` names (any with `tar`
   does), this copies one, and the same with `artifacts` the other:

   ```bash
   docker run --rm --volume <project>_personas:/from:ro --volume "$PWD":/to --entrypoint tar <image> -C /from -cf /to/personas.tar .
   ```

   And this puts a copy back, into an empty volume of that name:

   ```bash
   docker run --rm --volume <project>_personas:/to --volume "$PWD":/from:ro --entrypoint tar <image> -C /to -xpf /from/personas.tar
   ```

3. From a release before 3.0.0, make room for an empty database now
   ("Upgrading from 2.x" below). Start the stack. `migrate` applies what is new (a second or so), then
   `kage` starts:

   ```bash
   docker compose --file deploy/compose.yaml up --detach --wait
   ```

**Never keep a sidecar of the old release.** Without the build of step 1,
`up` starts the `:dev` images that are there, whatever is checked out. Kage
and its sidecars speak one contract, and Kage asks nothing of a sidecar
that speaks another, older or newer. Every page at level 2 or 3 of a
persona of that engine ends `provider_error` with `other_contract` (one of
the other engine may take a retry), no persona is generated for it, and
no warm-up visit is made. The log says `the sidecar speaks another
contract than Kage` with the engine and both versions, and `/readyz` lists
the sidecar in `mismatched_sidecars`; with no sidecar of the release it is
`503`. Level 0 goes on, and level 1 where a Firefox persona exists: none is
made without its sidecar. After an upgrade, look:

```bash
curl -s http://127.0.0.1:8080/readyz   # "mismatched_sidecars": [] after a complete upgrade
```

**A migration** may take as long as it needs and is never cut. With `docker
compose up` of a new release and no step 2, `migrate` runs while the old
`kage` still serves, but for the last moment: Compose stops it shortly before
`migrate` ends. Where `migrate` refuses the database, no `kage` runs afterwards.
An index on a table in use is built with `CONCURRENTLY`, which holds no
writes (a test of the store checks every migration, F269). When such a build
is cut off, the next `migrate` says that the index exists already. Once
`pg_stat_activity` shows no build any more, drop it (`DROP INDEX CONCURRENTLY`
and the index's name) and run `migrate` again; never run two at once.

### Tables without their record

`migrate` and every other command that reads the database also refuse one that
has tables of the names Kage uses, but no record that its migrations made them
(`_sqlx_migrations` is empty or missing), and change nothing in it (F588):

```
the database already has tables that Kage creates (jobs), without the record of its migrations, and nothing in it was changed: start with an empty database (docs/runbooks/fetching.md, "Tables without their record")
```

Either another program keeps its tables there: give Kage a database of its own
and name it in `database.url`. Or it is Kage's and the record was lost, as in a
restore of some of the tables: restore the whole backup, `_sqlx_migrations`
included, into an empty database.

### Upgrading from 2.x

**3.0.0 starts with an empty database.** It does not take over that of an
earlier release: `migrate`, `kage serve` and every other command that reads
the database refuse it and change nothing in it.

```
the database is of a release before 3.0.0, which this one does not take over, and nothing in it was changed: start with an empty database (docs/runbooks/fetching.md, "Upgrading from 2.x")
```

There is no command that moves the data. What goes with the old database:

- **The API keys.** Make new ones (`kage key create`) and hand them out.
- **Jobs, results, stored pages, sessions and the response cache.** Let the
  open jobs end, or cancel them, and fetch what you still want of their
  results before step 2.
- **The audit trail.** To keep it, export it before step 2, while Postgres
  runs (the backup of step 2 has it too):

  ```bash
  docker compose --file deploy/compose.yaml exec -T postgres psql --username kage --dbname kage --command "COPY audit_events TO STDOUT CSV HEADER" > audit.csv
  ```

- **The personas, with their cookies and browser profiles.** Each address gets
  a new one, which warms up first. A site that knew the old one meets another
  browser on the same address, without the cookies it had set, as after
  `kage persona regenerate`.
- **What Kage knew of its addresses.** The pool itself comes back from your
  provider or list. Which site had met which address as a program (level 0, a
  scout) is forgotten: a site may be read as a person from an address that has
  said `kage` to it, or the other way round. Only addresses the sites have not
  met yet avoid that.
- **What Kage had counted, and what it waited for.** The traffic of the
  current term: where the provider reports none (a declared list, a list at a
  URL), the monthly cap starts anew. The replacements of the term, of which
  `proxies.replacements_per_month` allows as many again. And the pauses and
  cooldowns of sites: one that had turned Kage away is asked again at once.

Step 2 comes first, with the copies of `personas` and `artifacts`: they and
the database's backup are the only way back. Then, in place of the old
volumes, step 3 makes empty ones. **This deletes the old installation's
database, profiles, stored pages and files on their way for good:**

```bash
docker compose --file deploy/compose.yaml down
docker volume rm <project>_pgdata <project>_personas <project>_artifacts <project>_sidecar-files
```

With a Postgres of your own, make a new empty database and name it in
`database.url` instead; the old one can stay as it is. The volumes
`personas`, `artifacts` and `sidecar-files` go all the same, once step 2 has
its copies: nothing in the new database names what they hold.

Your own files need a look as well:

- **`kage.yaml`, the environment and your policies**: every setting that is
  gone or has another name is under "Breaking" in `CHANGELOG.md`. A file that
  still has one is refused, and the message names it.
- **Grafana** (profile `observability`) keeps the dashboard
  `kage-cache-robots`, whose panels stay empty: `kage-cache` has taken its
  place. Delete the old one by hand.
- **A policy directory of your own** needs `policies/consent-dialogs.yaml`,
  which came with 2.2. Without the file no consent dialog is answered: `kage
  config check`, the line `policies loaded` in the log of the start and the
  answer of `POST /v1/admin/policies/reload` say `consent_platforms` 0. The
  images carry the shipped directory.
- **A caller's `Authorization` header goes at level 0 only**, since 2.2. At
  level 1 it is refused (`422 header_denied`).

**Going back.** The older release's `migrate` refuses the newer schema and
the stack does not start:

```
migration error: migration 37 was previously applied but is missing in the resolved migrations
```

(`kage serve` of the older release says "the database has migrations
[37] that this version of kage does not know; it was migrated by a newer
version".) The backup is the only way back.

First take out of your own files what the older release does not know, or
it does not start. For 2.2 that is `egress.scout_quarantine` (there
`robots.scout_quarantine`), `list_url` (`KAGE__LIST_URL__SOURCES` too),
`engines.firefox.generator` and `selftest.browser.like_headless_warn`; it
knows neither `proxies.provider: list_url` nor a declared proxy without a
login. For 2.1 and older it is also `server.audit_retention_days`, and
`consent:` in a policy file of your own. The shipped policies need nothing:
they are in the image, and the
older image has its own.

Then restore the backup into an empty database and start the older
release with its own images. Do not leave out the build: without it the
newer release's `:dev` images start again, and their `migrate` takes the
restored database forward, or refuses it where it is of a release before
3.0.0. Keep this page open, too: the older tag's copy
of it lacks that step.

```bash
docker compose --file deploy/compose.yaml down
docker volume rm <project>_pgdata
git checkout <older tag>
docker compose --file deploy/compose.yaml build
docker compose --file deploy/compose.yaml up --detach --wait postgres
docker compose --file deploy/compose.yaml exec -T postgres pg_restore --username kage --dbname kage --clean --if-exists < kage-before-upgrade.dump
docker compose --file deploy/compose.yaml up --detach --wait
```

With the published images, set `KAGE_IMAGE` and
`KAGE_BROWSER_CHROMIUM_IMAGE` back to the older release's digests before
the first of these commands, and in place of the `build` line build
`browser-firefox` alone, as in step 1. Take the digests from the older
tag's GitHub release: the `compose.yaml` of a tag still names those of the
release before it.

If you copied `personas` and `artifacts` in step 2, put the copies back
before the last command. Without them the browser profiles and the stored
pages stay as the newer release left them; those of a release before 3.0.0
are gone if you removed the volumes.

What was fetched after the upgrade is not in the backup, and what was still
to do when it was taken is done again. A job that was open then goes on from
there, though the newer release has ended it since: its sites are asked again
for the pages read after the upgrade, and its webhook is sent again.

A `POST` of such a job is sent again too. Where it must not arrive twice,
cancel the job once the release is up (`POST /v1/jobs/{id}/cancel`); it may
have been sent by then.

A flow would click and send its forms again. From release 3.0.0 on, end such
flows after every restore of a backup, whatever it was for, between
`pg_restore` and the last command:

```bash
docker compose --file deploy/compose.yaml run --rm migrate
docker compose --file deploy/compose.yaml run --rm --no-deps kage job end-flows
```

It ends every open flow that can click, type, press or select with the reason
`backup_restored`, tells its webhook and prints how many there were and which.
Send again those you want. If it fails on the way, it names those it ended
until then: run it again for the rest. With `--dry-run` it only says which. Flows that only
read, batches and crawls go on. It refuses while a server runs on the database.

A release before 3.0.0 does not have the command. There, cancel such a flow
once the release is up (`POST /v1/jobs/{id}/cancel`). It may have clicked by
then.

## Pace

What follows is a persona's pace, at levels 1 to 3. A request at level 0
has no persona and waits only for the site's own limits: its concurrency
and requests per minute, the breaker's pause (until the pause's end, which
its refusal names as `retry_at`; never for the trial that follows, F126),
and the pause after server errors. While
a suspected outage of the pool holds the site's plain exit (spec §7.3), it
waits for that exit (`plain_exit_unavailable` with `retry_at`, F193).

A site is one site however its host is spelled: `Example.org.`, with the
dot of the DNS root at its end, is `example.org` to the pace, the breaker,
the cooldowns, the daily cap, the plain exit and the cache, and is asked
for as `example.org`. A host with two dots at its end (or one at its
start) names no host and is refused `ssrf_denied` before anything is sent
(F104).

A persona that fetched a page from a domain keeps that domain's work for
its visit: bursts of pages with the gaps of the pacing profile at the
persona's own factor, breaks between bursts, and a long break after a few
bursts (`visit_bursts`, `visit_break_ms` in `policies/pacing-profiles.yaml`).
A new visitor is chosen only while fewer than `domain_concurrency` personas
are visiting. The gap counts from the start of the previous page and is a
floor: a browser page that the persona dwelt on for longer than the gap is
followed at once. A synchronous request does not wait for a visitor's
break. Two personas never start within the same moment: a start that a
persona's own pace did not time is kept apart from the previous such start
(`scheduler.visit_start_spacing`).

Each persona has a day of its own from its seed (up between 06:30 and
08:30, to bed between 22:30 and 00:30 in its time zone, shifted a little
every day: `scheduler.active_hours`). What that means is per domain
(`active_hours` in `policies/domains.yaml`): `prefer` (default: a job never
wakes a sleeper, a synchronous request may), `enforce`, or `ignore`.

## After a block

- The persona stays away from the domain for the policy's cooldown for the
  outcome, scaled by the confidence of the signature that matched, never
  under `scheduler.cooldown_floor` (5 min), moved by up to
  `scheduler.cooldown_jitter` (a tenth) so that personas blocked together
  do not come back together. `kage persona show <id>` lists it.
- Its browser is closed: nothing of the wall stays open.
- Another persona tries after a pause (`scheduler.retry_pause`), from
  another /24 and preferably another network, up to the policy's retries,
  at the request's level: nothing moves a request to another level, and a
  block on the http path is never retried in a browser.
- At level 0 a block is the answer at once: no persona cools, nothing is
  tried from another address, and the breaker does not count it. A network
  failure, a timeout or a 5xx is tried again from the same exit after the
  same pause.
- The domain's breaker counts it. After `breaker_threshold` blocks within
  an hour the domain is paused for `breaker_pause`, and `domain_paused` is
  raised. After the pause one request is the trial: served, the domain
  flows again; blocked, the pause doubles (up to
  `scheduler.breaker_max_pause`, 6 h). While the trial is out, another
  request at level 1, 2 or 3 is answered `domain_paused` with a
  `retry_at` up to 10 minutes away (`scheduler.breaker_trial_timeout`), and a
  job waits. The trial may be free much sooner: a flow that finds another of
  its sites on trial already gives its own back at once (F461). The state is
  in `domain_breakers`:

  ```sql
  SELECT domain, state, block_count_1h, trips, paused_until FROM domain_breakers;
  ```

  To end a pause by hand, after reading why the site blocked, close the
  breaker: `UPDATE domain_breakers SET state = 'closed', paused_until =
  NULL, trips = 0, block_count_1h = 0, trial_started_at = NULL WHERE domain
  = '...';`. The personas that were blocked keep their cooldowns.

Server errors and timeouts cool no persona and do not count on the breaker.
Three in a row from one domain, across personas, leave it alone for
30 s, twice as long with every further one, up to 10 min
(`scheduler.server_errors`); any other answer ends the row.

## Consent dialogs

A persona at level 3 answers a site's cookie or consent dialog before it
starts reading, by hand: a short pause, the pointer to the control and a
click, like every other click it makes (spec §10.4, [ADR
0018](../adr/0018-consent-dialogs-answered-by-hand.md)). It refuses
everything that is not essential unless the site's policy says otherwise
(`policies/domains.yaml`):

```yaml
domains:
  "news.example":
    consent: accept   # reject (the default), accept, or leave
```

`leave` looks for no dialog. The dialog belongs to the site that shows it:
after a redirect, a client redirect included, the setting of the site the
visit came to counts, and not that of the site you asked for (F313).
Warm-up visits answer the same way; a still visit (level 2) and a flow
answer nothing. At most 1000 entries of `domains.yaml` may set a `consent`
that differs from what holds around them, as the browser is told of each
with every visit. Where a dialog's first layer has no refusal, the persona opens
its settings and clicks a plain "Reject all" there, else a "Save" whose
choices all read off; it never turns a choice, and leaves the dialog
otherwise. The site keeps the answer in the
persona's profile, so its next visit sees no dialog; there is nothing in
Kage's database to clear. To have a persona asked again, the site's own
cookie has to go, which only a new profile does (`kage persona retire`).

What a page came to is in its result, `behavior.consent`; its `layer`
is 1 for the dialog's first layer, 2 where the persona opened its
settings:

| `outcome` | What happened | What to do |
|---|---|---|
| `not_seen` | No dialog the recognisers know showed | Nothing, unless the page shows one: then add its platform to `consent-dialogs.yaml` |
| `answered` | Clicked, and the dialog went away (on layer 2: its settings refused or saved with everything off) | Nothing |
| `no_control` | Layer 1: no control for the answer came into the window, and no settings the file names; or a refusal of one word ("Decline") in a dialog whose text does not say "cookie" or where nothing accepts in the file's words; left as it was. Layer 2: the settings opened, and they had no plain refusal and no save with every choice off (or never opened); left there | Name the platform's settings layer in `consent-dialogs.yaml` if it is missing, or add what the accepting button says to `accept`; or accept for that site if the page behind the dialog is what you need, or leave it |
| `not_on_control` | Something covered the control; nothing was clicked | Look at a screenshot of the page; usually a second overlay |
| `still_shown` | Clicked, and the dialog stayed | The selectors in the file likely name the wrong control: fix them |

`kage_consent_dialogs_total{engine,platform,outcome,layer}` counts them, warm-up visits included; a rise
of `not_on_control` or `still_shown` for one platform usually means the
platform changed its markup.

The recognisers are `policies/consent-dialogs.yaml`: per platform a
marker, the dialog, the shadow root's host where there is one, the
refusing and accepting controls, and the settings layer (`settings`,
`panel`, `panel_reject`, `panel_save`, `choices`) as CSS selectors; a
`choices` selector that matches nothing, or a platform with no `panel`,
means no save is ever clicked; then words in six languages for dialogs no
platform's selectors find (`panel_reject` holds only words that refuse
everything: a bare "Reject" on a settings layer is often one purpose's). Edit it like the other
policy files: it is checked and reloaded on save, an invalid version keeps
the last good one and raises an alert, and `kage config check` reports
how many platforms it names. An emptied file (nothing, comments alone or
`null`) is refused on a reload while recognisers are in force, but at a
start it is taken and recognises nothing; `{}` clears the recognisers. A
directory without the file recognises no
dialog and raises no alert, also when the file is deleted while Kage
runs; to turn answers off, set `consent: leave` under `defaults`. A policy
directory of your own that was made before 2.2 has no such file: copy the
shipped one into it. Dialogs inside frames and in closed shadow roots are not
seen.

## The forwarder

Every persona's browser and http client is given kage's own forwarder as
its proxy (`forwarder.bind`, `forwarder.advertise`), under a credential
that names only the persona. The plain client of level 0 has a credential
that names only its exit (`plain-<proxy id>` for a site's plain exit of
the pool, `plain-host` for the host's connection), never a persona. The
provider's credentials stay in the kage process. In compose the sidecars
reach it as `http://kage:8899`; it is never published on the host, and
must not be. Under `egress.mode: direct` the forwarder has no upstream: it
resolves and checks every target itself and connects only to an address
it checked ([levels-and-egress.md](levels-and-egress.md#the-hosts-own-connection-egressmode-direct)).

With `just dev` kage runs on the host and the sidecars in containers.
`scripts/dev-env.sh` hands it what the compose file gives the kage container
from `deploy/.env` (`KAGE_EGRESS_MODE`, the keys and lists of the proxies,
the browser majors, the generator), and advertises the forwarder as
`http://host.docker.internal:8899`, a name `deploy/compose.dev.yaml` gives
the sidecars for the host. The forwarder asks every client for a persona's
credential, but it is not meant to be reachable from outside the machine:
on a host with a public interface, firewall the port or set
`KAGE__FORWARDER__BIND` to the address of the Docker bridge with the port
(`172.17.0.1:8899`).

It refuses, without an answer a page could read: a target the SSRF guard
refuses (loopback, private ranges, the names of the compose network), a
persona that is unknown, retired (one that an operator retired or regenerated
ends its page first) or cooling for its proxy, a proxy that is not usable,
and every new connection while a leak is on record or the budget is used
up. In the log (`RUST_LOG=kage_scheduler=debug`) each refusal is one line,
`the forwarder refused a connection`, with its reason.

It also refuses a persona's browser whose context its own process does
not own: the browser of a server that was killed while it read a page,
still open in its sidecar under a credential as good after the restart
(F241). The new server takes that context up again at the persona's next
page (when the server came back at another address, the sidecar starts the
browser anew first, on the same profile: its session cookies are gone, as
after an ordinary stop, F560), and while the killed server's operation
still runs on it, or the sidecar cannot say what it runs, the attempt waits
(`context_busy` if that never ends) and nothing of that browser is relayed. A sidecar that
cannot say is logged at `warn`, `the sidecar could not say what the
persona's context runs`, with why (each probe takes at most 5 s): an
attempt that gives up `context_busy` after such lines met a sidecar that
did not answer, not necessarily a busy context. A context that runs
nothing is owned at once: the page the killed server left in it is
relayed from then on, its polling, beacons, lazy loads and service
worker included, until the new navigation replaces it. So is a browser
the sidecar still closes after it forgot its context (a close may
stall). Each refusal is logged, `the forwarder refused a
browser whose context this process does not own`, with the persona and
the target: at `info` once a minute per persona, at `debug` otherwise.
Such lines after a crash are that browser's last requests; they stop
once the sidecar closes the idle context, or once the new server owns
it. The persona's http client is relayed meanwhile: it has a token of
its own.

`kage persona selftest`, `kage selftest browser` and `kage selftest http`
run in their own process with a forwarder of their own, which hands a
persona's browser, or the stand-in of `kage selftest browser --proxy`
(F105), the persona's credential as the server's does; the provider's
credentials stay in kage. A persona whose browser the server holds open
(for up to `scheduler.context_idle`, 5 min, after its last page) cannot be
self-tested from the command line at that moment: the sidecar answers
`context_conflict`. Try again a few minutes later.

## The bandwidth budget

The forwarder counts every byte per persona (none for a plain client of
level 0), per domain being fetched and per exit (`egress`: `pool` or
`host`); the counts are in `bandwidth_usage`, by the hour, and in
`kage_bandwidth_bytes_total{direction,egress}`:

```sql
-- This month, by domain and exit, in MB.
SELECT domain, egress, round(sum(bytes_up + bytes_down) / 1e6, 1) AS mb
FROM bandwidth_usage WHERE hour >= date_trunc('month', now())
GROUP BY domain, egress ORDER BY mb DESC LIMIT 20;
```

`(idle)` is what a browser sent while its persona was fetching nothing:
its own background traffic. A row is kept `server.audit_retention_days` (400),
and never less than the term the budget runs over; until the provider's account
was read none is deleted (F595). Only the bytes of the pool (`egress: pool`)
count against the budget: the host's own connection under
`egress.mode: direct` is not the provider's. The budget (`bandwidth.monthly_cap_gb`, 250)
runs over the provider's subscription term, or the calendar month before
the account was read, and is judged on the larger of Kage's count and the
provider's own: the provider also bills health probes and command-line
self-tests, which do not pass the forwarder.

- At 80 % (`bandwidth.warn_at`): `bandwidth_budget_warning`, once per term,
  with the day the cap would be reached at the rate so far.
- At the cap: `bandwidth_budget_exhausted`, once per term. With
  `bandwidth.hard_stop: true` (default) nothing is fetched until the term
  ends: requests are answered `bandwidth_exhausted`, the forwarder relays
  nothing new, open browsers are closed, warm-up visits and scheduled
  self-tests wait. Health probes go on. To go on fetching, raise
  `bandwidth.monthly_cap_gb` (after buying the traffic) and restart, or set
  `bandwidth.hard_stop: false` to be alerted only.

## Browsers stay open

A persona's browser context stays open between the pages of its visit and
for `scheduler.context_idle` (5 min) after the last one. It is closed
earlier after a block, when the persona is retired (as soon as the page it
reads is over), when another persona needs the engine's slot
(`scheduler.max_contexts_per_engine`, which must equal the sidecar's
`SIDECAR_MAX_CONTEXTS`; the least recently used context that is not in the
middle of a visit goes first), at a stop, and at shutdown. The sidecar's
own `SIDECAR_CONTEXT_IDLE_MS` (6 min in compose) is only the backstop.
With `KAGE_SIDECAR_MAX_CONTEXTS` lowered in `deploy/.env` and Kage's number
left as it was, the pages of further personas end with `context_limit` until
a browser closes: lower `KAGE__SCHEDULER__MAX_CONTEXTS_PER_ENGINE` of the
service `kage` with it, in an override file (`docs/runbooks/engine-chromium.md`
shows one).

## Processor counts of chromium personas (follow-up F25)

A chromium persona reports the processor count the generator drew for it,
but never more than the logical CPUs its sidecar's host shows
(ADR 0009). The compose `cpus:` limit is a quota and does not change what
the browser reports. So on a host with fewer CPUs than the draws, every
chromium persona whose draw is larger reports the host's count.

What bounds the count is the list of CPUs the container may run on
(`Cpus_allowed_list` in `/proc/self/status`), and `nproc` in the
`browser-chromium` container prints how many those are. Measured on a host
with 32 logical CPUs: a container with `cpus: 2` still shows 32, one with
`cpuset: "0-3"` shows 4. So a `cpuset` on the sidecar lowers the count its
personas report, and `cpus:` does not.

How much of the spread is left depends on the host. 400 draws of the
generator, for a Linux claim:

| Logical CPUs of the host | What 400 personas report |
|---|---|
| 32 or more | the draws: 23 different counts from 2 to 32, most often 8 (82), 16 (66), 12 (62) and 4 (41) |
| 8 | 8 for 301 of them (75 %), and 2, 3, 4, 6 or 7 for the rest |
| 4 | 4 for 366 of them (92 %), and 2 or 3 for the rest |

The owner accepted this on 2026-12-21: the spread is documented, not sized
away (round G). Nothing in Kage warns of it, and the scheduler does not
change any of it. Compare `hardware_concurrency` in
`kage persona show <id> --json`, which is the draw, with `nproc` in the
container: the smaller of the two is what a page reads. An operator who
wants the draws to survive gives the chromium sidecar a host with more
CPUs. A persona that moves to a host with another number of CPUs may report
another count from then on.
