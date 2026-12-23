<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/header-dark.svg">
  <img alt="kage: a mouse cursor silhouetted against the moon above a row of houses. A shinobi is not invisible. A shinobi is unremarkable." src="docs/assets/readme/header-light.svg">
</picture>

<div align="center">

[![CI](https://github.com/Serpe-nt/Kage/actions/workflows/ci.yaml/badge.svg?branch=main)](https://github.com/Serpe-nt/Kage/actions/workflows/ci.yaml?query=branch%3Amain)
[![Release](https://img.shields.io/github/v/release/Serpe-nt/Kage?sort=semver&display_name=tag)](https://github.com/Serpe-nt/Kage/releases/latest)
[![Licence](https://img.shields.io/badge/licence-MIT%20OR%20Apache--2.0-blue)](#license)
[![Rust](https://img.shields.io/badge/rust-1.99.0-orange)](rust-toolchain.toml)
[![Coverage](https://img.shields.io/endpoint?url=https%3A%2F%2Fraw.githubusercontent.com%2FSerpe-nt%2FKage%2Fgh-pages%2Fcoverage.json)](docs/runbooks/repo.md#badges)

[Quick start](#quick-start) · [Levels](#levels) · [Egress](#where-requests-leave-from) · [Results](#what-you-get-back) · [Measured](#measured-not-promised) · [Docs](#docs)

</div>

Kage (影, *shadow*) is a self-hosted API that fetches web pages. Each request
picks a camouflage level, from a plain HTTP client that says it is Kage up to
a long-lived persona: a real browser on a household connection that scrolls,
reads and clicks the way its person would, with a fingerprint drawn from real
devices and pacing with breaks and nights.

One `docker compose` stack gives you a REST API for fetches, batches, scripted
flows, crawls, extraction, sessions and webhooks, with metrics and traces.
Kage holds no credentials for any site, never logs in, never solves a
CAPTCHA, and below level 3 never pretends to be a person.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/flow-dark.svg">
  <img alt="How one fetch travels: your app calls Kage, which applies the site&#x27;s policy, pacing and a persona; levels 0 and 1 go through its HTTP client, levels 2 and 3 through a real browser; every byte passes Kage&#x27;s forwarder, which guards and counts it, and leaves through the proxy pool or your own connection, never both, to the site." src="docs/assets/readme/flow-light.svg">
</picture>

It is built for security teams seeing their own defences as a stranger
would, platform teams reading what their own sites serve, researchers and
pen-testers with written authorization for their targets, and anyone reading
public pages at a human pace.

## Responsible use

Whoever runs Kage answers for how it is used.

- **Authorization is yours.** Read only your own sites, public pages and
  targets you have written authorization for. Kage can't tell them apart,
  and it records, checks and holds no authorization for any site.
- **Follow the law and each site's terms**, which differ by country and by
  site. Stop when a site asks you to.
- **A level is how you appear, not whether you may.** Below level 3 Kage says
  what it is: level 0 sends `User-Agent: kage/<version>` unless you name
  another client, and levels 1 and 2 behave like no person. A site's floor
  (`min_level`) is the operator's to set.
- **Stay polite.** A person who spends a whole day on one site reads some
  300 pages of it, with breaks, from one address. That is the default for
  one persona under `human`, and more from one address looks like a bot.
  You decide how much to ask for: Kage fetches it, and
  [tells you](docs/runbooks/api.md#when-you-ask-for-more-than-a-days-reading)
  when a site is asked for more than its visitors read in a day at the
  daily cap in force. A faster pacing raises that cap (5000 under `fast`)
  and the notice with it: whether its pace reads like a person is yours to
  judge.
- **`robots.txt` is a per-site choice.** Readers never ask for it, so asking
  marks the address that does. Kage asks only where the domain policy says
  `report` or `enforce`, from an address that never reads the site. Under
  `enforce` it obeys the file fully, `Crawl-delay` included. Where the policy
  says nothing, every response says the file wasn't asked for. Choose
  `enforce` for any site whose rules you mean to follow.
- **No access you weren't given.** No external CAPTCHA solving, no logins, no
  write actions on targets, and never the pool and your own address for one
  site. These are design decisions; please don't send patches that change
  them.
- **Handle personal data with care.** Retention defaults are short. Keep only
  what you need and delete it when done.
- **Do no harm.** No overloading sites, evading bans placed on you for abuse,
  fraud, harassment or surveillance.

Background: D10, D13, D46 and D50 in [docs/00-decisions.md](docs/00-decisions.md),
[ADR 0006](docs/adr/0006-no-solvers-no-direct-mode.md), and
[ADR 0012](docs/adr/0012-camouflage-levels-and-egress.md), which replaced
0006's never-direct rule with the operator's choice of one egress.

## Quick start

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/quickstart-dark.svg">
  <img alt="Five steps: clone v2.2.0, write the secrets into deploy/.env, choose the egress (direct or a pool), start the stack with docker compose, and wait for /readyz to answer 200." src="docs/assets/readme/quickstart-light.svg">
</picture>

You need Linux or WSL2 with Docker Engine 27+, Compose v2, git, curl and bash.

```bash
git clone https://github.com/Serpe-nt/Kage.git kage && cd kage
git checkout v2.2.0
scripts/dev-secrets.sh                              # writes deploy/.env; keep it
echo 'KAGE_EGRESS_MODE=direct' >> deploy/.env       # leave from this machine
echo 'KAGE_PERSONAS_WARMUP=false' >> deploy/.env    # try-out only
docker compose --file deploy/compose.yaml up --build --detach --wait
until curl --silent --fail http://127.0.0.1:8080/readyz > /dev/null; do sleep 5; done
```

`dev-secrets.sh` writes random local secrets to `deploy/.env`, which git
ignores. Under `direct`, **every site you fetch sees your address**. For a
proxy pool, set `KAGE_WEBSHARE_API_KEY`, `KAGE_STATIC_LIST_FILE` or
`KAGE_LIST_SOURCES_FILE` instead
([below](#where-requests-leave-from)). Without the warm-up line, a new
persona first spends a few hours reading popular neutral sites, as a new
household browser would.

The first build takes six to ten minutes on 32 cores, up to 40 on a small
machine. The API listens on loopback only and speaks plain HTTP; put a
TLS-terminating reverse proxy in front to serve other machines. `/readyz`
returns `200` once a persona is ready.

Create a key (the token is shown once) and fetch a page you may fetch:

```bash
docker compose --file deploy/compose.yaml exec kage \
    kage key create --name operator --scope admin --scope fetch

curl http://127.0.0.1:8080/v1/fetch \
    --header "Authorization: Bearer <token>" \
    --header 'Content-Type: application/json' \
    --data '{"url": "https://example.org/", "level": 3}'
```

Level 3 takes as long as a person reading the page, tens of seconds; level 0
answers at once. On a real site pick one level and set the site's floor: an
address that says it is Kage and then reads like a person is a bot that
admitted it.

Next: [first-start.md](docs/runbooks/first-start.md) for the whole first
start, [api.md](docs/runbooks/api.md) for keys, limits, jobs, crawls and
sessions. Released images are signed and attested, and run by digest
without building kage or the Chromium sidecar
([deploy/compose.yaml](deploy/compose.yaml) says how).

## Levels

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/levels-dark.svg">
  <img alt="What a site sees at each level. 0, plain, no persona: a client that says it is Kage (User-Agent kage/&lt;version&gt;); one request. 1, http-emulated: a browser on the wire (TLS and HTTP/2); Firefox personas, not yet Chrome ones. 2, browser-fast: a real browser that sends no input, stays min_dwell, and leaves; a few seconds. 3, human: the persona&#x27;s browser scrolls, reads, rests and clicks, with breaks and nights; a person; about 35 s a page at the median." src="docs/assets/readme/levels-light.svg">
</picture>

Use 0 for pages `curl` could read, 2 for sites that need a browser but don't
watch how it's read, 3 for sites that watch. Level 1 is a Firefox
persona's own http client: Camoufox 156's TLS, HTTP/2 and navigation headers
on a profile Kage built and checked against its own capture of the browser,
with no page behaviour. Chrome 155 personas have no level 1 yet (no published
TLS library can send its signature algorithms), so a request only they may
serve is refused (`level_unavailable`); `kage config check` lists the engines
that have it.

- A request without a level is refused (`level_required`).
- The level is a ceiling. A block at level 0 is the answer, never a reason to
  try a browser.
- A request below the site's floor is refused (`level_below_policy`), never
  raised:

  ```yaml
  # policies/domains.yaml
  domains:
    "shop.example.org":
      min_level: 3
  ```

A level-3 page takes about 35 seconds at the median, so a persona reads about
a hundred pages an hour, plus the pacing between pages. Full table, costs and
the 1.x upgrade:
[levels-and-egress.md](docs/runbooks/levels-and-egress.md).

## Where requests leave from

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/egress-dark.svg">
  <img alt="Two routes from Kage to the site, never both. The proxy pool, the default: no site sees your address; one persona per proxy, from Webshare (KAGE_WEBSHARE_API_KEY) or a declared list (KAGE_STATIC_LIST_FILE). Your own connection (KAGE_EGRESS_MODE=direct): every site sees your address; it needs nothing but Docker." src="docs/assets/readme/egress-light.svg">
</picture>

`egress.mode` is `proxies` (the default) or `direct`, and `kage config check`
refuses a mix: a visitor who jumps from a residential address to the host's
is a bot. Under `proxies`, no site sees the host's address; the provider's
API or list, the webhooks and two lookups do
([all of them](docs/runbooks/proxies.md#what-leaves-from-the-hosts-own-address)).
Level 0 leaves from one address per site (a plain exit, else the site's
scout). Under `direct`, one to four personas stand for the host, placed
where a lookup finds it or at `egress.direct.country`, and level 0 leaves
from the host. Either way, every browser and client goes through Kage's
forwarder, so the SSRF guard and the byte count always hold.

With `proxies.provider: auto`, Kage takes Webshare when its key is set, else a
declared list, else the lists your vendor serves at a URL
(`KAGE_LIST_SOURCES_FILE`); `kage config check` says which, and what it can't
do. Webshare places each persona where a geo lookup finds its address and
replaces a burned address automatically, within a monthly budget. A declared
list is one `host:port:username:password:country[:locale]` per line, or YAML
with more fields such as `timezone`. Each persona sits where its entry says,
verified by the lookup; you edit the list yourself, and an entry without a
country serves level 0 only. The list holds passwords: make it readable by
`uid 65532` only. Its health probes use `checkip.amazonaws.com`, whose
operator sees every proxy address, unless you name your own echo. Guides:
[proxies.md](docs/runbooks/proxies.md), [personas.md](docs/runbooks/personas.md),
and [adding a provider](CONTRIBUTING.md#adding-a-proxy-provider).

## What you get back

Anything fetched returns `200` with a result; a block is an outcome, not an
HTTP error.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/anatomy-dark.svg">
  <img alt="A fetch result, trimmed, with six parts marked. 1, outcome: ok, a block, or provider_error; a block is not an HTTP error. 2, persona: a handle for your key; a key without the admin scope never sees a proxy, an address, a seed or a fingerprint. 3, attempts: every try, by whom, how it ended, how long. 4, behavior: what the reader did on the page. 5, robots and cached: the robots.txt verdict, and whether the cache answered. 6, dom_html: the extras you asked for with include." src="docs/assets/readme/anatomy-light.svg">
</picture>

`outcome` is `ok`, `challenge_passed`, a block (`challenge_failed`,
`captcha`, `forbidden`, `rate_limited`, …, explained in `block`), or
`provider_error` with a `reason`. At level 0 `persona` is `null` and each
attempt names its `exit` instead. `include` picks the extras: `dom`, `raw`,
`headers`, `extract` (text, markdown, metadata, links), `xhr`, `screenshot`,
`pdf`, `console`.

<details>
<summary>The whole result, trimmed</summary>

```json
{
  "id": "0192…",
  "state": "finished",
  "outcome": "ok",
  "level": 3,
  "status": 200,
  "final_url": "https://example.org/article",
  "headers": [{ "name": "content-type", "value": "text/html; charset=UTF-8" }],
  "dom_html": "<!doctype html>…",
  "persona": { "id": "p_3f9a6c0d12e4b87a", "engine": "chromium", "claimed_os": "linux", "country": "DE" },
  "attempts": [
    { "n": 1, "render": "browser", "outcome": "ok", "status": 200, "total_ms": 41250,
      "persona": "p_3f9a6c0d12e4b87a", "engine": "chromium", "exit": null, "reason": null }
  ],
  "behavior": { "scroll_reached": 0.84, "scroll_ended_by": "patience", "patience_ms": 38900,
                "dwell_ms": 6100, "moves": 23, "notches": 41, "referer_strategy": "direct" },
  "block": null,
  "robots": { "fetched": false, "allowed": true, "matched_rule": null, "crawl_delay": null },
  "cached": false
}
```

</details>

Batches, flows and crawls return the same per page. The contract is the
OpenAPI document at `/openapi.json`, committed as
[crates/kage-api/openapi.json](crates/kage-api/openapi.json).

## Measured, not promised

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/measured-dark.svg">
  <img alt="Live detection scores. Chrome 155 claiming Linux (2026-10-19) and Camoufox 156 claiming Windows (2026-10-18): 100 of 100 each on 34 checks of bot.sannysoft.com and CreepJS, pass mark 90. CreepJS: headless 0 % and stealth 0 % for both; like headless 38 % for Chrome, 6 % for Camoufox. Home connection under direct, 2026-10-20: 100 of 100 for both. kage-core mutation score 93.4 % against a gate of 70 %." src="docs/assets/readme/measured-light.svg">
</picture>

The 1.0.2 engines were checked live, through residential proxies, against
[bot.sannysoft.com](https://bot.sannysoft.com/) and
[CreepJS](https://abrahamjuliot.github.io/creepjs/). The score and its pass
mark (`min_score` 90) are Kage's own; Chrome's 38 % "like headless" is shown because hiding it
would be the opposite of measuring. The runs are recorded as baselines in
[tests/fixtures/selftest/](tests/fixtures/selftest/), and any run worse on
any check fails.

A detection page is not a site that watches, so a pass there is necessary,
not sufficient. Nothing here claims Kage can't be told apart. The live suite
needs real proxies and runs only on the maintainer's word; no nightly live
result is published. Every pull request runs coverage, a parity suite over
both engines, capture and behaviour tests, and wire checks against recorded
fingerprints.

**Known limits**, each written down where it was decided:

- No browser passes hardware-rooted attestation (Private Access Tokens and
  the like), and some vendors probe the automation transport itself
  ([decisions](docs/00-decisions.md), "Honest limits").
- All personas on one host draw the same canvas pixels and text metrics
  while each names its own graphics card (T1).
- WebGL comes from Mesa's software renderer, in a configuration no stock
  Chrome reaches by itself, the same for every persona on a host (T7). The
  answer is the host's own GPU.
- Background networking is off, so Chrome never fetches a variations seed
  and sends Google no `X-Client-Data` header (T5).
- Chrome's built-in AI APIs answer `unavailable`, so no page can make a
  persona download a model through the pool (T6).
- Chrome personas claim Linux, the system they run on
  ([ADR 0009](docs/adr/0009-chromium-personas-claim-linux.md)).
- Under `direct`, one address does everything.

T1, T5, T6 and T7 are explained under
[Known tells](docs/security-review.md#known-tells).

## Configuration and the command line

`kage` reads `kage.yaml` (or `--config` / `KAGE_CONFIG`), and `KAGE__SECTION__KEY`
variables override it. [deploy/kage.example.yaml](deploy/kage.example.yaml)
lists every key. Secrets never live in that file: they come from the
environment or from a file named by `<VARIABLE>_FILE`, and `kage` won't start
without them.

```bash
kage config check   # validate, then print the effective configuration, secrets redacted
kage proxy list     # the pool; also `health`, `replace` and `egress`
kage persona list   # the personas; also `show`, `selftest`, `regenerate` and `retire`
kage fetch <url> --level <0-3>   # one request through the whole pipeline
kage key create     # an API key; also `list`, `revoke` and `rotate`
kage job list       # the jobs of every API key, or of one (--key)
kage cookies list   # the http path's cookie jars, values hidden; also `clear`
kage serve          # the API, the pool, the personas and the scheduler
```

Per-site behaviour is data in [policies/](policies/) (`domains.yaml`,
`pacing-profiles.yaml`, `block-signatures.yaml`, `consent-dialogs.yaml`),
reloaded on change. An invalid file keeps the last good policy and raises an
alert.

## Docs

- [Spec](docs/01-spec.md), the contract, and [decisions](docs/00-decisions.md)
  D1–D56, with the reasons in [ADRs](docs/adr/)
- [Plan](docs/02-plan.md), [pinned versions](docs/versions.md) and the
  [changelog](CHANGELOG.md)
- [Runbooks](docs/runbooks/) for operators: first start, proxies, personas,
  levels, the API, keys, engine upgrades, block reports, observability,
  releases
- [Security review](docs/security-review.md): threats, findings and known tells
- [OpenAPI 3.1 document](crates/kage-api/openapi.json)

## Contributing

Fixes, providers for other proxy vendors, sharper tests and clearer docs are
welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) first: `just setup`, then
`just ci` runs what a pull request runs. Building needs rustup, Node.js 24
with corepack and [just](https://just.systems) 1.58+. Everyone follows the
[code of conduct](CODE_OF_CONDUCT.md). Repository settings, CI and releases
are in [docs/runbooks/repo.md](docs/runbooks/repo.md).

## Security

Report vulnerabilities privately through GitHub's advisory form ("Report a
vulnerability" on the Security tab), never in a public issue.
[SECURITY.md](SECURITY.md) covers scope, supported versions, and which known
tells are documented limits rather than vulnerabilities.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option. Unless you explicitly state otherwise, any contribution you
intentionally submit for inclusion in this work, as defined in the Apache-2.0
license, shall be dual licensed as above, without any additional terms or
conditions.

Third-party components keep their own licenses. Two notes on the Firefox
sidecar ([ADR 0008](docs/adr/0008-agpl-ua-parser-js-in-firefox-engine.md)):

- `camoufox-js` asks for `ua-parser-js` 2.x, which is AGPL-3.0-or-later. The
  workspace uses the MIT-licensed 1.0.x line, so no AGPL package is in the
  tree.
- **The Firefox sidecar image is not published.** Camoufox bundles
  Microsoft's and Apple's font files, and a public image would redistribute
  them. Build it where it runs with `just build-images`. This is a cautious
  default, not legal advice.
