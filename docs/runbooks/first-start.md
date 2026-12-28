# First start

From a machine with Docker to a first page fetched through a persona. The
whole stack is built from this repository; nothing but Docker, git and
curl is needed on the host.

## The machine

- Linux (or WSL2 on Windows), Docker Engine 27 or newer with Compose v2,
  git, curl.
- 4 cores and 8 GB of memory for the stack as shipped (two sidecars of
  4 GB each at most, kage 1 GB, Postgres 1 GB: 10 GB where all of them
  are at their limit at once). The first build took 13 GB
  of disk when measured for 3.0.0: the three images and Postgres about
  5.1 GB (the Firefox image alone 3.6 GB, the Chromium image 1.3 GB), and
  the build cache, 5.7 GB by Docker's count, until `docker builder prune`
  frees it. Leave room beyond that: the browser profiles and the stored
  pages grow from there.
- The first build compiles Kage and downloads Chrome and Camoufox (about
  1.4 GB: the Camoufox archive alone is 1.29 GB). It took 7 minutes on one
  of GitHub's machines; a slower network or fewer cores take longer.

## 1. The code and the secrets

```bash
git clone https://github.com/Serpe-nt/Kage.git kage && cd kage
git checkout v3.0.3
scripts/dev-secrets.sh
```

`scripts/dev-secrets.sh` writes `deploy/.env` (mode 600, ignored by git)
with random values for the database password, the shared secret of Kage
and its sidecars, the master key that encrypts proxy credentials at rest,
and the Grafana admin of the observability profile. Running it again
keeps what is there. Keep the file: a new `KAGE_MASTER_KEY` leaves the
stored proxy credentials sealed until the next sync with the provider
([rotating-keys.md](rotating-keys.md)). Never commit it.

## 2. Where requests leave from

One line in `deploy/.env` says it ([proxies.md](proxies.md), "Three ways
to run"):

- **Webshare**: `KAGE_WEBSHARE_API_KEY=<key>`. The pool is the account's
  static residential proxies, one persona per proxy, placed where the geo
  lookup finds them.
- **A declared list** of any vendor's proxies:
  `KAGE_STATIC_LIST_FILE=<path>`, an absolute path or one relative to
  `deploy/`. The `kage` service mounts the file read-only and reads it again
  at every sync; it holds passwords, so let the container's user read it
  and nobody else (`sudo chown 65532 <file> && sudo chmod 0400 <file>`).
  One `host:port:username:password:country[:locale]` per line, or the YAML
  form with `timezone` and `city`. **Each entry's country is a
  declaration**: its persona speaks that country's language (or the
  declared locale's) in its zone, and a lookup only verifies it. An entry
  without a country carries no persona and serves level 0 only. Its probes
  read the public echo `checkip.amazonaws.com`, whose operator sees every
  proxy address; name your own echo to keep the pool private.
- **A list your vendor serves at a URL**: `KAGE_LIST_SOURCES_FILE=<path>`,
  a file that names each https URL with its country. Kage reads the list
  there at every sync, from this machine's own address
  ([proxies.md](proxies.md#a-list-at-a-url)).
- **This machine's own connection**: `KAGE_EGRESS_MODE=direct`. No
  proxies: one persona stands for the host (up to four with
  `egress.direct.personas`), placed where a lookup of the host's address
  finds it, and **every site sees the host's address**. Read
  [levels-and-egress.md](levels-and-egress.md) before choosing it for real
  work.

```bash
echo 'KAGE_EGRESS_MODE=direct' >> deploy/.env
```

Kage takes Webshare when its key is set, else the declared list, else the
lists at a URL (`proxies.provider: auto`). `kage config check` says which,
and what it cannot do (a list replaces nothing). With none of them, and the
mode left at `proxies`, the stack starts, the pool stays empty, and every
fetch is refused with `503 unavailable`.

A new persona warms up for a few hours before it does real work (step 3).
For a try-out, add `KAGE_PERSONAS_WARMUP=false` to `deploy/.env`: the
persona is ready as soon as it is made.

## 3. The stack

```bash
docker compose --file deploy/compose.yaml up --build --detach --wait
curl http://127.0.0.1:8080/healthz
curl http://127.0.0.1:8080/readyz
```

`migrate` applies the schema and exits; `kage` starts after it. For an
upgrade, follow [fetching.md](fetching.md#upgrading-kage) instead of this
command: it has the backup, which is the only way back, the empty database
that 3.0.0 starts with, and the Firefox image, which is not published and
has to be built again. The API
is published on `127.0.0.1:8080` only; to serve other machines, put a
reverse proxy that terminates TLS in front of it
([api.md](api.md#where-it-listens)). `/readyz` says `ready` once the
database answers, a sidecar is up and a persona is ready.

One server per database: Kage is single-instance (ADR 0005). A second
`kage serve` on the same database exits at once with "another kage server
is running on this database" (F174); stop the first, and the second
starts, taking up the jobs the first held once their leases run out. A
server that was killed holds nothing: the next one starts at once. A
server cut off from its database stops writing to it 45 to 50 s after
its last answer ("this server could not confirm ... that it holds the
database's server lock"), before Postgres could give the lock to another
one, cuts the pages it was reading (the jobs it held are taken up again
once their leases run out), and exits with code 75 within 20 s
(`EX_TEMPFAIL`; every other failure of `kage serve` exits 1). So does a
server that was already stopping (a `SIGTERM`, `docker compose stop`)
when it lost the lock: it stops waiting for its pages and exits within
the same 20 s. Its exit
message says whether it could end its sessions in the database on the way
out: when it could, the lock is free at once; when the database was still
out of reach, Postgres lets the lock go about a minute after the last
answer, and until then a server started is refused as if another one
ran. Compose starts it again, and it serves once it holds the lock again.
A cut that heals within 30 s never stops the server: its next look takes
the lock again.

The pool and the personas build themselves: within a few minutes every
proxy is health-checked and gets a persona (under `direct`, the host's
persona is made once a lookup has placed the host), which then warms up
for a few hours by visiting popular neutral sites, as a new household
browser would ([personas.md](personas.md)), unless warm-up is off.
`/readyz` answers `200` once a persona is ready:

```bash
until curl --silent --fail http://127.0.0.1:8080/readyz > /dev/null; do sleep 5; done
```

```bash
docker compose --file deploy/compose.yaml exec kage kage proxy list
docker compose --file deploy/compose.yaml exec kage kage persona list
```

## 4. The first key and the first page

```bash
docker compose --file deploy/compose.yaml exec kage \
    kage key create --name operator --scope admin --scope fetch
```

The token (`kage_<id>_<secret>`) is shown once and stored only as a hash.

```bash
curl http://127.0.0.1:8080/v1/fetch \
    --header "Authorization: Bearer <token>" \
    --header 'Content-Type: application/json' \
    --data '{"url": "https://example.org/", "level": 0}'
```

```bash
curl http://127.0.0.1:8080/v1/fetch \
    --header "Authorization: Bearer <token>" \
    --header 'Content-Type: application/json' \
    --data '{"url": "https://example.org/", "level": 3}'
```

Pick a site you may fetch. Every request names its `level`: 3 is a
persona's browser as a person, 2 a browser that loads the page and
leaves, 1 a Firefox persona's own HTTP client, 0 a plain HTTP client that
says it is Kage; below 3 Kage is not pretending to be a person. Under
`direct` both requests leave from the host's address: on a real site
choose one level, and give the site a floor (`min_level`) so that nobody
reads it both ways ([levels-and-egress.md](levels-and-egress.md)). The
first answers at once, the second takes as long as a person reading the
page. The answer is the result:
its `outcome`, the page's status and headers, what was captured, and how
the visit went.
[api.md](api.md) is the guide to what a request may ask for, jobs,
crawls, sessions and the admin endpoints; [fetching.md](fetching.md) says
what happens on the way.

## 5. Watching it

```bash
docker compose --file deploy/compose.yaml --file deploy/compose.observability.yaml \
    --profile observability up --detach --wait
```

Grafana on `http://127.0.0.1:3000`, user `admin`, the password
`KAGE_GRAFANA_ADMIN_PASSWORD` of `deploy/.env`: dashboards, alerts and the
traces of every request ([observability.md](observability.md)).

## Every day after

| Task | Where |
|---|---|
| More proxies, a proxy that is down, an address to replace | [proxies.md](proxies.md) |
| A persona that fails its self-test, retiring one | [personas.md](personas.md) |
| A site that blocks | [block-report.md](block-report.md) |
| A site's floor (`min_level`), the host's own connection, upgrading from 1.x | [levels-and-egress.md](levels-and-egress.md) |
| A key that leaked, rotating the secrets | [rotating-keys.md](rotating-keys.md) |
| A new Chrome or Camoufox | [upgrading-an-engine.md](upgrading-an-engine.md) |
| Stopping and upgrading Kage | [fetching.md](fetching.md#stopping-the-server), [fetching.md](fetching.md#upgrading-kage), the release notes in `CHANGELOG.md` |

The database is the volume `pgdata`. Back it up from the repository's root,
as every command here:

```bash
docker compose --file deploy/compose.yaml exec -T postgres pg_dump --username kage --format custom kage > kage.dump
```

[fetching.md](fetching.md#upgrading-kage) has the way back ("Going back"):
`pg_restore`, then `kage job end-flows` before the server starts, or a flow
that clicked after the backup was taken clicks again.

A policy directory of your own (`policies.dir`) takes the place of the
shipped one as a whole: start from a copy of `policies/`, all four files.
Without `consent-dialogs.yaml` no consent dialog is answered, and nothing
is raised. The files under `policies/` of the checkout are only what the
image is built with: a change there does nothing to a running Kage. Copy
them, change the copy, and mount it over `/etc/kage/policies` in the
override below. Kage reads the files again when one of them changes. Change
or replace the files, not the directory: when the directory itself is
replaced, or a symbolic link to it is pointed elsewhere, Kage goes on with
what it had read, and nothing says so, until it is started again.

For a page under way, what Kage read anew holds in part. The request keeps the
level, engines and pacing it was taken up with, and its attempt the site's
`breaker_threshold` and `breaker_pause`. But what comes back is judged by the
block signatures in force at that moment, and a block keeps the persona away
for the new `cooldowns`. A job's page is taken up when its turn comes, not when
the job was sent.

Settings of your own beside the shipped files go into
`deploy/compose.override.yaml` (`deploy/.env` holds the variables the
shipped file reads). Compose reads `deploy/compose.override.yaml` only when it finds the files
itself; a command that names `--file` reads exactly what it names. With
an override, every command names both files, `docker compose --file
deploy/compose.yaml --file deploy/compose.override.yaml ...`: one that
names only `compose.yaml`, as the commands of these runbooks do, recreates
the service without it, and nothing says so. The stored pages are in
`artifacts`, the browser profiles in `personas`.

The stack has no `kage.yaml`, of which the runbooks speak. Set a key as a
variable of the service `kage` (`KAGE__CRAWL__MAX_SEEDS: 200` for
`crawl.max_seeds`), or mount a file of your own and name it:

```yaml
# deploy/compose.override.yaml
services:
  kage:
    environment:
      KAGE_CONFIG: /etc/kage/kage.yaml
    volumes:
      - ./kage.yaml:/etc/kage/kage.yaml:ro
```

The file lies in `deploy/` then, and the image's user (65532) has to be able
to read it. A variable wins over the file, those `compose.yaml` sets
included.
