# Runbook: repository, CI and releases

How the repository is configured, what CI runs, and how to cut a release.
Settings that live in GitHub rather than in git are written down here so they
can be re-applied.

## Branch protection on `main`

Spec §21 requires: pull requests only, required checks, linear history, and
conventional commits enforced by a check.

| Setting | Value |
|---|---|
| Require a pull request before merging | on |
| Required approvals | 0 while the project has one maintainer; raise it when a second one joins |
| Require status checks to pass | on, branch must be up to date |
| Required status check | `ci-ok` |
| Require linear history | on |
| Require conversation resolution | on |
| Allow force pushes, allow deletions | off |
| Apply to administrators | on |
| Allowed merge methods | squash and rebase; merge commits off (a milestone's pull request is merged with rebase, so that its commits stay as they were made) |
| Require signed commits | off for 1.0 (recommended below) |

`ci-ok` is the last job of `ci.yaml`. It fails unless every job passed but
the two that are no checks (`mutants`, `coverage-badge`), so it is the only
check that has to be marked as required, and adding a job to CI does not need
a settings change. A job that failed, was cancelled or was skipped turns it
red; only `commits` may be skipped, which runs on pull requests alone.

Apply the protection with an admin token:

```bash
gh api --method PUT repos/Serpe-nt/Kage/branches/main/protection --input - <<'JSON'
{
  "required_status_checks": { "strict": true, "contexts": ["ci-ok"] },
  "enforce_admins": true,
  "required_pull_request_reviews": { "required_approving_review_count": 0 },
  "required_linear_history": true,
  "required_conversation_resolution": true,
  "allow_force_pushes": false,
  "allow_deletions": false,
  "restrictions": null
}
JSON
```

```bash
gh api --method PATCH repos/Serpe-nt/Kage \
  --field allow_merge_commit=false --field allow_squash_merge=true --field allow_rebase_merge=true \
  --field delete_branch_on_merge=true
```

Apply them once `ci-ok` has run on `main`: a required check must exist
before it can be required. The milestones M0 to M11 reached `main` without
pull requests (decision D30); the first push to `origin` fast-forwards
`main` by those commits, and `ci.yaml` runs on that push. From then on
every change goes through a pull request.

## Actions, the token and the scanners

Set once, with branch protection, by an admin of the repository:

| Setting | Value |
|---|---|
| Actions permissions | GitHub's own actions and the listed ones: `Swatinem/rust-cache@*`, `anchore/sbom-action@*`, `docker/build-push-action@*`, `docker/login-action@*`, `docker/metadata-action@*`, `docker/setup-buildx-action@*`, `pnpm/action-setup@*`, `sigstore/cosign-installer@*`, `taiki-e/install-action@*` |
| Require actions to be pinned to a full-length commit SHA | on (every action is pinned so already) |
| Default `GITHUB_TOKEN` permissions | read only; a workflow asks for more per job |
| Allow GitHub Actions to create and approve pull requests | off |
| Fork pull requests | approval required for every outside contributor before a run |
| Secret scanning, push protection | on |
| Dependabot alerts | on; version updates off (pins move in a pull request of their own, the fingerprint-critical ones never by a bot, `docs/versions.md`) |
| Private vulnerability reporting | on: it is the route `SECURITY.md` and `CODE_OF_CONDUCT.md` name (the "Report a vulnerability" button of the Security tab) |
| Description, topics | "Self-hosted web fetching API with camouflage levels: a plain client, a real browser, or a long-lived persona on a residential address, chosen per request."; `rust`, `axum`, `browser-automation`, `camoufox`, `playwright`, `residential-proxies`, `web-fetching`, `security-testing` |
| Wiki, projects, Discussions | off (decision D52: the documents live in the repository, and there is no roadmap page) |

```bash
gh api --method PUT repos/Serpe-nt/Kage/actions/permissions \
  --field enabled=true --field allowed_actions=selected --field sha_pinning_required=true
gh api --method PUT repos/Serpe-nt/Kage/actions/permissions/selected-actions --input - <<'JSON'
{
  "github_owned_allowed": true,
  "verified_allowed": false,
  "patterns_allowed": [
    "Swatinem/rust-cache@*", "anchore/sbom-action@*", "docker/build-push-action@*",
    "docker/login-action@*", "docker/metadata-action@*", "docker/setup-buildx-action@*",
    "pnpm/action-setup@*", "sigstore/cosign-installer@*", "taiki-e/install-action@*"
  ]
}
JSON
gh api --method PUT repos/Serpe-nt/Kage/actions/permissions/workflow \
  --field default_workflow_permissions=read --field can_approve_pull_request_reviews=false
gh api --method PUT repos/Serpe-nt/Kage/actions/permissions/fork-pr-contributor-approval \
  --field approval_policy=all_external_contributors
gh api --method PATCH repos/Serpe-nt/Kage --input - <<'JSON'
{ "security_and_analysis": {
    "secret_scanning": { "status": "enabled" },
    "secret_scanning_push_protection": { "status": "enabled" } } }
JSON
gh api --method PUT repos/Serpe-nt/Kage/vulnerability-alerts
gh api --method PUT repos/Serpe-nt/Kage/private-vulnerability-reporting
gh api --method PATCH repos/Serpe-nt/Kage --input - <<'JSON'
{ "description": "Self-hosted web fetching API with camouflage levels: a plain client, a real browser, or a long-lived persona on a residential address, chosen per request.",
  "has_wiki": false, "has_projects": false, "has_discussions": false }
JSON
gh api --method PUT repos/Serpe-nt/Kage/topics --input - <<'JSON'
{ "names": ["rust", "axum", "browser-automation", "camoufox", "playwright",
            "residential-proxies", "web-fetching", "security-testing"] }
JSON
```

Check what is in force with `gh api repos/Serpe-nt/Kage/private-vulnerability-reporting`
(`{"enabled": true}`) and `gh api repos/Serpe-nt/Kage --jq '{description, has_wiki, has_projects, has_discussions}'`.

A new action in a workflow needs its owner in the list above, here and in
the setting, or its run fails before the first step.

## Commits

Commit subjects and pull request titles follow
[Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/):
`<type>(<scope>)?!?: <description>` with the types `build`, `chore`, `ci`,
`docs`, `feat`, `fix`, `perf`, `refactor`, `revert`, `style`, `test`.

- Locally, the `commit-msg` hook rejects other subjects. `just setup`
  installs the hooks by pointing `core.hooksPath` at `.githooks/`.
- In CI, the `commits` job checks the pull request title and every commit
  the pull request adds.

Every commit records its author's name and e-mail address, and a public
repository shows them. To keep an address out of new commits, turn on
"Keep my email addresses private" in GitHub's e-mail settings (and "Block
command line pushes that expose my email") and commit with the address
GitHub gives there:

```bash
git config user.email "<id>+<user>@users.noreply.github.com"
```

The commits made before stay as they are. Signed commits are not required;
to sign them anyway with the same SSH key as the release tags:

```bash
git config gpg.format ssh
git config user.signingkey ~/.ssh/kage_release_signing_ed25519.pub
git config commit.gpgsign true
```

## What CI runs

`ci.yaml` runs on every pull request, on pushes to `main` and in the merge
queue. Each job calls the same `just` targets a developer runs locally, and
`just ci` runs all of them in one go.

| Job | `just` targets | Gates |
|---|---|---|
| `commits` | `scripts/check-conventional-commits.sh` | PR title and commit subjects |
| `rust` | `fmt-check-rust`, `lint-rust`, `setup-sqlx`, `sqlx-check`, `test-rust` | rustfmt, clippy `-D warnings`, migrations and committed query data, tests |
| `rust-coverage` | `cov-rust` | the same tests instrumented, a build of its own: 80 % line coverage on the gated crates |
| `node` | `fmt-check-node`, `lint-node`, `lint-observability`, `lint-docs`, `lint-scripts`, `test-scripts`, `contract-check`, `test-api-client`, `test-node-part rest` | prettier, tsc, eslint, the dashboards and alert rules (promtool), the README's badges and figures, every `*.sh` executable in git, the gate scripts' own tests, the sidecar contract, the API test client, vitest but for the parts below |
| `node-parity`, eight legs | `test-node-part parity-<engine>-<n>`, `test-node-part print`, `test-node-part session` | each engine's parity suite, in three parts, the print suite and the sessions' |
| `node-coverage` | `cov-node-merge` | 80 % line coverage on each of the sidecar's five packages, from the nine parts above together; fails when a part is missing |
| `security` | `deny`, `hardening`, `secrets`, `sbom` | cargo-deny, cargo-audit, pnpm audit, sidecar license policy, `openssl-sys` check, the container checklist on the Dockerfiles and compose files, gitleaks, CycloneDX SBOMs |
| `images` | `build-images kage browser-chromium`, `save-images` | the builds of the two published images; the jobs below load them from the run's `images` artifact |
| `image-checks` | `load-images`, `build-images browser-firefox`, `hardening-images`, `scan-images`, `sbom-images` | the container checklist on the images, Trivy (fixable HIGH and CRITICAL), SBOM per image |
| `e2e`, four legs | `load-images`, `build-images browser-firefox`, `test-e2e <scripts>` | the stack end to end and the load test's design A |
| `mutants` | `mutants-diff` | reported on every pull request: the mutants of the lines it changes in `kage-core`, as far as a 26-minute budget reaches (the job ends green when the budget is spent, so the run is not cancelled and the CI badge does not read it as failing); the gate (70 % on `kage-core`, `just mutants`) is run before a milestone is merged |
| `coverage-badge` | none | on a push to `main` only: writes the figure `cov-rust` measured to the `gh-pages` branch ("Badges" below); not a check, and `ci-ok` does not wait for it |
| `ci-ok` | none | fails unless every job above but `mutants` and `coverage-badge` passed |

### Why the suites are split

A pull request is merged only on an up-to-date `main`, so every merge waits
for a run of its own, and the run is as long as its longest chain of jobs.
Three rules keep the chain short without testing less (F224; the figures are
in the pull request that split it, [Serpe-nt/Kage#120](https://github.com/Serpe-nt/Kage/pull/120)):

- **The sidecar's suite runs once, instrumented.** It ran twice, plain and
  under coverage. V8 counts coverage in the engine and changes no code a test
  runs, and both runs took the same time. It is split into the projects of
  `sidecar/vitest.config.ts`: each parity suite, real browsers one at a time,
  over `PARITY_PARTS` of them, whose tests take turns by their place in the
  file; `print`, the one file that took over half of the `node` job's tests
  (12 to 14 of 23 to 27 minutes on 2026-12-24, F444); `session`, 12 of the 27
  minutes that `rest` had come to on 2026-12-26; and `rest`, every other
  file. `just test` and `just cov` still run all of it on one machine.
- **The images a release publishes are built once** and handed to the jobs
  that need them as an artifact. The Firefox image never is: anyone signed in
  to GitHub can download an artifact of a public repository, and the image
  holds Microsoft's and Apple's fonts (ADR 0008). Each job that needs it
  builds it: five times a run, 65 to 108 s each, nearly all of it Debian's
  packages and the 1.3 GB Camoufox archive. That is the price of the rule:
  handing the image or its layers on needs an artifact, a registry or a
  build cache, and each of them is a copy that leaves the job (F284).
- **The end-to-end scripts need nothing of each other**: each starts a stack
  of its own. `just test-e2e crawl load` runs the ones named.

When a chain grows, raise `PARITY_PARTS` and the matrix of `node-parity`, or
move a script to another leg of `e2e`. `scripts/ci-workflow.test.mjs` (in the
`node` job) fails when a part or a script has no leg, when a script is in two,
when `ci-ok` does not wait for a job, when a job or step but the ones it
names may fail without failing the run (`continue-on-error`), or when a step
of any workflow or composite action would hand on an image a release does
not publish, by one of the commands the test lists (docker's own ways to
save, push, export or cache an image, and a few tools for registries). It
reads them as YAML, so a comment or another way to write a key hides
nothing; a tool it does not know gets by (F284). GitHub runs 20 jobs of one account at
a time, over all its repositories, and a run starts with 14: more legs shorten
one run and make two at once wait.

Every step that uses `.github/actions/setup-rust` is bounded to 15
minutes, and the action bounds and retries each `apt-get` call and gives up
a stalled cache download after five minutes per segment, so a slow mirror
or cache costs a retry or a cold build, never the job's whole limit (F207:
`apt-get update` once stalled the `rust` job to its 45 minutes). The calls
are in `scripts/apt.sh`, which `just setup-chrome` and `just setup-camoufox`
use too. A package list that cannot be read is a warning there, not a
failure: the runner's image brings lists of repositories Kage takes nothing
from, and a `403` of one of them once failed a parity leg. What must succeed
is the installation itself (F284). Outside
`ci.yaml`, `image-scan.yaml` scans `main`'s images every morning ("Daily
image scan" below).

### Running a job again after a day

The `images` artifact is kept for one day. "Re-run failed jobs" on an older
run finds it gone: `.github/actions/load-images` then builds the two images
in the job, about eight minutes, with a warning, and the job goes on
(F284). It does the same when the download fails for another reason or its
digest does not match: nothing of such a file is loaded. An artifact that
was downloaded whole but cannot be loaded still fails the job. `node-coverage` has no such
way out: its parts (`node-part-*`) are kept for three days, and after that
run all jobs again, not the failed ones.

### The issue forms

GitHub does not show a form it cannot read as a form. `scripts/issue-forms.test.mjs` holds every form in
`.github/ISSUE_TEMPLATE` to GitHub's documented rules for its keys, types,
ids and options, read as YAML 1.1: an unquoted `No` or `Yes` is a boolean
there and makes the form invalid (F78). GitHub publishes the rules as prose
only, so the test has them written down. If GitHub changes them, change the
test.

### The end-to-end suite at any hour

`just test-e2e` passes at any hour of the day, and a run may span midnight.
Until F154 it could not: no gate, rerun or merge was started whose end-to-end
stage would run between 22:00 and 05:50 UTC, a third of every day. Two
things tied the suite to the wall clock, and neither was what it tests:

- **The worlds' personas slept.** Every world's personas are Germans (their
  proxies are DE), and under the shipped `active_hours: prefer` a persona is
  awake from 06:30 to 08:30 until 22:30 to 00:30 Berlin time, a job never
  wakes one, and so a job or a flow started at night waited for the
  morning: `tests/e2e/guard.sh`'s flow stayed `queued` until 05:56 UTC on a
  run at 01:33 UTC. Every script now starts from the policies of
  `tests/e2e/policies.sh`: the shipped files with the defaults'
  `active_hours` at `ignore`, which is the policy for "the hour does not
  matter here" (spec §11). How the planner treats a persona's day is tested
  under a clock of its own one layer down (`kage-core`'s
  `schedule/planner/tests.rs` and `schedule/day.rs`).
- **The field round's days were UTC days.** `tests/e2e/field.sh` gave its
  sites a window of 00:00 to 23:59 UTC. A run near midnight met the end of
  the window before site 2's wall, ran site 1 a second time "the same day"
  after midnight, or, when the wall came between 00:00 and about 01:12, read
  its cooldown (24 h × 0.95, ending 22.8 h on, before 23:59) as "the day goes
  on" and waited for 23:59: a gate that reached the script at 00:08 UTC was
  cancelled at 01:11. The sites now keep their days in a fixed-offset zone
  (`Etc/GMT±n`) where it is between noon and one o'clock when the script
  starts: the window ends 11 to 12 hours on, the wall cools the persona past
  it, and the date does not change before the script ends.

Each script is also bounded by `e2e_bound` in the `justfile`: one that waits
for something that never comes fails with `did not end within`, and its own
trap takes its stack down (`timeout` signals the script and everything it
started), instead of holding its job until GitHub cancels it.

Both were shown with the clock moved by libfaketime, not by waiting for
the night: in kage, its migrations, the world's node helpers and the
scripts' own `node`, `curl` and `date` (F154's pull request has the
evidence). On `main`, `guard.sh` at 02:00 UTC and `field.sh` started at
23:58 or at 00:00 UTC failed; with these changes they passed, and so did
the whole suite at 02:00 UTC and across 00:00 UTC, but for
`observability.sh`, which cannot be run that way: Jaeger, Prometheus and
the Docker daemon keep the real clock (libfaketime cannot move a Go
binary), so they hold nothing of a moved kage. Its world ignored the hour
already, and it passed at 02:22 UTC on GitHub (run 41752925582).

### No end-to-end step waits for a persona's break

`tests/e2e/policies.sh` changes a second default: `pacing` is `fast`, not
`human` (F347). Under `human` a persona breaks after 4 to 14 pages of one
host. About one such break in ten is longer than the 180 s of a synchronous
fetch, and so is nearly every break after a visit of two to five bursts. A
step that only one persona may serve is then answered `202`. It ended
`main`'s run 51305681194: the tenth page of `api.sh`'s one Firefox persona
fell into a break of 643 s.

Gaps and breaks are kept per persona and host, in the memory of the process. What
each script asks of one persona on one host, at most, and what bounds the
wait:

| Script | Pages of one persona on one host | Bound | Under `human` |
| --- | --- | --- | --- |
| `api.sh` | 10 in Firefox and 2 in Chromium on `fixture.kage.test`, 1 on `lenient.kage.test` | 180 s, then `202` | failed by chance |
| `observability.sh` | 4 on `fixture.kage.test` | 180 s per job | no break before a fifth page, which only a job of one visitor would have waited for |
| `guard.sh` | 11 on `pub.kage-guard.test` | 180 s, then `202` | failed by chance until it named `fast` itself (2026-11-05); the default does it now |
| `fetch.sh`, `direct.sh` | 1: every `kage fetch` is a process with a scheduler of its own | none of its own: `e2e_bound`, 20 min | never waits for one; `fetch.sh` still reads its site under `human` |
| `jobs.sh`, `crawl.sh`, `extract.sh`, `pool.sh`, `field.sh` | dozens in the first two, about a dozen in `extract.sh`, a few in the others | 4 s (`jobs.sh`) or 180 s for a fetch, minutes for a job | name `fast`, or a profile made for the step, for each host they read |
| `load.sh` | 200 between three | 240 s, and 720 s for `load` | pacing is what it tests: `fast`, and `load`, which has `human`'s shape and caps |
| `smoke.sh`, `echo.sh`, `declared.sh` | none: self-tests and direct calls are not paced | | |

A step that is about pacing names its profile. One that names `human` must
ask for the first page of its host, which waits for nothing.
`scripts/e2e-policies.test.mjs` fails when the suite's default could make a
page wait longer than 5 s, when a world does not start from `policies.sh`,
and when a script or API client that did not before names `human` or
`patient` or makes a profile with breaks. The breaks, visits and caps of
`human` are tested on the shipped file, under a clock of their own, in
`kage-core`'s `schedule/planner/tests.rs`.

Coverage gates:

- Rust: `scripts/check-rust-coverage.mjs` reads the llvm-cov summary and
  fails when one of the ten library crates (`kage-core`, `kage-store`,
  `kage-proxy`, `kage-http`, `kage-browser`, `kage-persona`,
  `kage-scheduler`, `kage-api`, `kage-crawl`, `kage-extract`) is below
  80 % line coverage; the `kage` binary is measured for the badge and not
  gated. The list and the threshold are `cov_gated_crates` and
  `cov_min_lines` in the `justfile`.
- Sidecar: each of the five packages (`engine-core`, `contract`, `server`,
  `engine-chromium`, `engine-firefox`) is held to 80 % line coverage,
  by the thresholds in `sidecar/vitest.config.ts`.

Database gates (`just sqlx-check`, `scripts/check-migrations.sh`): against a
throwaway Postgres in Docker, the migrations apply from an empty database,
`sqlx migrate info` shows every one installed with the checksum of its file,
applying them again changes nothing, and `.sqlx/` matches the queries in the
code. After changing a query or a migration, run `just sqlx-prepare` and
commit `.sqlx/`. Builds never need a database: the `justfile` and the image
build set `SQLX_OFFLINE=true`.

The `rust` and `rust-coverage` jobs need Docker: the store and CLI tests start Postgres
containers through testcontainers.

## Badges

The README shows five badges, and every number on them is the
repository's own. No third party holds a report or a token: GitHub
serves the files, shields.io draws four of the pictures from public
endpoints, anonymously.

| Badge | What it says | Where it comes from |
|---|---|---|
| CI | whether `ci.yaml` passed on `main` | GitHub's own badge of the workflow |
| Release | the latest release's tag | shields.io reading GitHub's releases of the repository |
| Licence | `MIT OR Apache-2.0` | static, the `license` of `[workspace.package]` in `Cargo.toml`; static because GitHub's own detection finds two licence files and reports Apache-2.0 alone, which would misstate the dual licence |
| Rust | the pinned toolchain | static, the `channel` of `rust-toolchain.toml` |
| Coverage | the Rust workspace's line coverage | the `coverage-badge` job: the figure `just cov-rust` measured, as `coverage.json` on the `gh-pages` branch, drawn by shields.io's endpoint badge |

`just lint-docs` (in CI's `node` job) fails when a static badge says
something else than its file, so a toolchain bump that forgets the
README fails there.

The coverage figure is every crate's lines under `crates/*/src`
together, counted as the gate counts them
(`scripts/check-rust-coverage.mjs --badge`), one decimal, rounded down;
green from 90 %, yellow-green from 80 %, yellow from 70 %, red below.
On every push to `main` the `coverage-badge` job, which holds
`contents: write` and nothing else, downloads that run's `rust-coverage`
artifact, and when the figure differs from the branch's, force-pushes one
commit with no parent holding `coverage.json` and nothing else, under the
job's own `GITHUB_TOKEN` sent as a header. It checks nothing out and runs
no code of the repository. GitHub Pages need not be on: shields.io reads
`https://raw.githubusercontent.com/Serpe-nt/Kage/gh-pages/coverage.json`.
Until the first push to `main` after the job exists, that badge says the
resource was not found.

**On a fork** the README's badges keep pointing at `Serpe-nt/Kage` and
render without a secret. A fork that enables Actions gets its own
`gh-pages/coverage.json` from its own token on a push to its `main`; its
README shows its own figures once the owner in the five image URLs is
changed (`REPOSITORY` in `scripts/check-readme-badges.mjs` with them).

## The README's figures

The README's pictures are SVG files in `docs/assets/readme/`, each in a
light and a dark theme, and the README picks one with `<picture>` so that a
figure matches the reader's GitHub theme. Each is drawn once, in
`docs/assets/readme/src/`, and names its colours only as `var(--token)`.
`node scripts/readme-figures.mjs` writes both themes from the two palettes
in that script. `just lint-docs` fails when a written figure is not what
its source makes, or a source names a token no theme defines, so to change
a figure, edit its source and run the script. The square icon
(`icon-light.svg`, `icon-dark.svg`), the logo without its wordmark, is made
the same way for avatars and social previews; the README does not show it.

The figures set their text in the reader's system fonts; the logo's
wordmark is drawn, so it looks the same everywhere. A figure that moves
holds still for a reader whose system asks for reduced motion.

## Where versions are pinned

`docs/versions.md` is the record. The pins themselves live in:

| What | Where |
|---|---|
| Rust toolchain | `rust-toolchain.toml`, and the builder tag in `deploy/docker/kage.Dockerfile` (the image build fails when they differ) |
| Rust crates | `[workspace.dependencies]` in `Cargo.toml`, `Cargo.lock` |
| Node | `sidecar/.nvmrc`, and the base tag in `deploy/docker/sidecar.Dockerfile` |
| pnpm | `packageManager` in `sidecar/package.json` |
| npm packages | each `package.json`, `sidecar/pnpm-lock.yaml` |
| cargo tools, scanner images | variables at the top of the `justfile` |
| just (CI bootstrap) | `.github/actions/setup-just/action.yml` |
| GitHub Actions | commit SHAs in `.github/` |
| Base images, Postgres | digests in `deploy/docker/` and `deploy/compose.yaml` |

A bump of anything in the fingerprint-critical table of `docs/versions.md`
is its own pull request and is never auto-merged.

## Nightly live suite

`nightly-live.yaml` runs the live suite (`just test-live`). It needs real
proxies and only ever hits the echo and detection test pages listed in
configuration, never a real target site.

Beside it, every night and without a secret, the `load` job runs the load
test's design B (`just test-load`): 200 queued fetches of the fixture site
under the test-only `load` profile at the shipped caps, in 540 s to 720 s,
in the fixture world of the end-to-end tests. It reaches no proxy and no
site of anyone's. Run it by hand, once, on the commit a release is tagged
on.

- The nightly schedule runs the `load` job every night and skips the
  live job until the repository variable `KAGE_LIVE_ENABLED` is set to
  `true`.
- A manual run (`workflow_dispatch`) names its `suite`: `load` (the
  default; no secret), `live` or `both`. The live job of a manual run
  fails with a clear error when a secret is missing.

  ```bash
  gh workflow run nightly-live.yaml --ref main -f suite=load
  ```
- Repository secrets it reads: `KAGE_WEBSHARE_API_KEY` and
  `KAGE_SECRETS_MASTER_KEY`.
- The repository variable `KAGE_LIVE_EXPECT_PROXIES` says how many proxies
  the Webshare plan has, when that is not 20.

The suite is `tests/live/run.sh`, one script per check:

| Check | Since | What it does |
|---|---|---|
| `tests/live/proxy-health.sh` | M2 | Reads the real proxy list into a throwaway Postgres and probes every proxy once with `kage proxy health`. Passes when the list has the expected number of proxies and each answers with a latency and a country. Contacts the Webshare API and the endpoints of `proxies.health` only ([proxies.md](proxies.md)). Its output names no proxy address. |
| `tests/live/http-selftest.sh` | M3 | Reads the real proxy list into a throwaway Postgres, picks two proxies by the date, and runs `kage selftest http` through each, one as the newest Chrome profile and one as the newest Firefox profile. A proxy that does not open its tunnel, or with which the connection is not up in time, is passed over for another, up to two times a profile, and the output names it by its place in the list and its country (F152, F284). A connection that ran out of its time may have reached the echo already, so the echo may see up to six addresses in a run. Passes when both fingerprints equal the recorded ones. Contacts the Webshare API and one fingerprint echo: the operator's own when `KAGE__SELFTEST__HTTP__ECHO_URL` is set, else the third-party echo of `selftest.http.third_party_url`, which sees the exit addresses ([fingerprint-echo.md](fingerprint-echo.md)). Requests no replacement. |
| `tests/live/browser-selftest.sh` | M4, M5 | For each engine of `KAGE_LIVE_ENGINES` (default `chromium firefox`), one after the other: starts that engine's sidecar image, hardened as in production, and a throwaway Postgres; picks two proxies by the date, never the two of the http check and the same two for every engine; runs `kage selftest browser --engine <engine> --third-party` through each. Passes when no check carries an automation flag or an identity mismatch, both pages could be read, the score is above the threshold, and no check is worse than in the baseline of that engine and major (`tests/fixtures/selftest/<engine>-<major>-live.json`); an engine without a baseline fails until one is recorded. Contacts the Webshare API and the pages of `selftest.browser.third_party_pages` (bot.sannysoft.com and CreepJS), which see the two exit addresses ([engine-chromium.md](engine-chromium.md), [engine-firefox.md](engine-firefox.md)); a page whose first load fails is loaded a second time after a pause of five seconds before it counts as unreachable, so a page may see one address twice in a run, and the check prints the attempt it was loaded on (F95). Requests no replacement. `KAGE_LIVE_RECORD=1` records a passing run as the baseline; the first recording of a new major is judged against the newest baseline of an older major of the same engine, and the old file is removed with the old image. `KAGE_LIVE_FIREFOX_CLAIMS` names the systems the two Firefox stand-ins claim (default `windows windows`; `windows macos` checks both). `KAGE_LIVE_IDLE_SECONDS` adds a measurement of the browser's own background traffic. The repository variable `KAGE_LIVE_ENGINES` narrows the nightly run to one engine. |
| `tests/live/personas.sh` | M6 | Only with `KAGE_LIVE_PERSONAS=1`, never in the nightly run. Starts both sidecar images, a throwaway Postgres and `kage serve` with warm-up off; waits until every usable proxy of the real pool has its persona and checks them (`tests/live/check-personas.mjs`: one persona per proxy, each where its proxy was observed to be, the mix within two personas of its shares, no shared seed, at least three screens); then runs `kage persona selftest --third-party` for one Chrome and one Firefox persona through their own proxies and judges the reports with the same baselines as the browser check. Contacts the Webshare API, the provider's echo and the geo lookup through every proxy (as the server does), and the pages of `selftest.browser.third_party_pages` through two proxies, which see those two exit addresses ([personas.md](personas.md)). Requests no replacement; no persona visits a site by itself. |
| `tests/live/jobs.sh` | M9 | Only with `KAGE_LIVE_JOBS=1`, never in the nightly run. Starts both sidecar images, a throwaway Postgres, a receiver of webhooks on the loopback and `kage serve` with warm-up off and the replacement budget at 0, at the shipped `human` pace, and asks the API for the two third-party detection pages only: a synchronous fetch in each engine, a batch of four items, a flow in each engine, their webhooks, and a fetch carried across a restart of the server (about a dozen page loads through the proxies of a few personas). `KAGE_LIVE_JOBS_ONLY=flows` runs the two flows alone (four page loads). A job never wakes a persona: at night in the pool's countries set `KAGE_LIVE_JOBS_ACTIVE_HOURS=ignore`. `tests/live/check-jobs.mjs` judges it and writes evidence without addresses. |
| `tests/live/host-persona.sh` | M16 | Only with `KAGE_LIVE_HOST=1`, never in the nightly run, and needs no provider secret: `KAGE_LIVE=1 KAGE_LIVE_HOST=1 tests/live/host-persona.sh`. Under `egress.mode: direct`, for each engine of `KAGE_LIVE_ENGINES` (default `chromium firefox`) on a throwaway Postgres: both sidecar images hardened as in production, `kage serve` with warm-up off and one host persona of that engine, placed where the lookup of this machine's own address finds it (no declared country); then `kage persona selftest --third-party` for it, judged with the same baselines as the browser check. Contacts, all from this machine's own address: the host's address echo and the geo lookup (`proxies.health.host_ip_url`, `geo_url`) once per run, the pages of `selftest.browser.third_party_pages` and what they load once per engine, and the browser's own background traffic ([levels-and-egress.md](levels-and-egress.md)). Evidence without the address, the city or the position. |

To run it locally:

```bash
KAGE_LIVE=1 KAGE__WEBSHARE__API_KEY=... KAGE__SECRETS__MASTER_KEY=... just test-live
```

## Daily image scan

`image-scan.yaml` builds the three images from `main` every morning at
04:41 UTC and runs `just scan-images` on them: the pinned Trivy, today's
advisory database, `--severity HIGH,CRITICAL --ignore-unfixed` and
`.trivyignore`, the same scan as the `image-checks` job and the release (F220).
A pull request's scan reads the database of its own day, so an advisory
published after `main` passed shows here the next morning instead of on
release day, when the release refuses the image (2.0.3's kage image was
refused for two zlib advisories that Trivy learned after CI had passed).
It needs no secret and asks for nothing but `contents: read`.

When it fails:

1. Read which image and which package the run names. A finding that a
   rebuild fixes (the engine images take Debian's updates at build, #53)
   goes away when the base or the package moves: move the pin in a pull
   request of its own (`docs/versions.md`).
2. A finding that cannot be fixed yet, and does not reach Kage, goes into
   `.trivyignore` with its reason, who accepted it and a review date
   (`exp:`), as the file's head says. An entry whose date has passed fails
   the scan again on that day: that is the reminder.
3. Do not tag a release while the scan is red: the release runs the same
   scan on the image it built and pushes nothing of one it refuses.

GitHub notifies the user who last changed the workflow's schedule of a
failed scheduled run. Run it by hand after a fix:

```bash
gh workflow run image-scan.yaml --ref main
```

## Releases

1. On `main`, set the version in `[workspace.package]` of `Cargo.toml`, move
   the Unreleased entries of `CHANGELOG.md` under the new version with its
   date (`## [X.Y.Z] - YYYY-MM-DD`), and merge that pull request. The same
   pull request names the new version in the `git checkout` of `README.md`
   and `docs/runbooks/first-start.md`, in the figure of the README's quick
   start, and in the table of `SECURITY.md`.
2. Wait for `ci` on the merge commit, and run the `load` job of
   `nightly-live.yaml` on it once by hand (the live job stays quiet):

   ```bash
   gh workflow run nightly-live.yaml --ref main -f suite=load
   ```
3. Tag the merge commit with an annotated tag signed by the owner's SSH key,
   and push the tag:

   ```bash
   git config gpg.format ssh
   git config user.signingkey ~/.ssh/kage_release_signing_ed25519.pub
   git tag --sign --message "Kage X.Y.Z" vX.Y.Z <merge commit>
   git push origin vX.Y.Z
   ```

   The public half of the key is listed in `.github/allowed_signers` on
   `main`, one line per key, with the tagger's e-mail address:
   `<e-mail> namespaces="git" ssh-ed25519 AAAA...`. The address is the one
   the tag is made under (`git config user.email`): the maintainer's
   GitHub noreply address, so that no tag or commit carries a personal
   address. Nothing checks that: `git verify-tag`, which `release.yaml` runs,
   goes by the key alone and names the address of the list, whatever address
   the tag was made under. Look at both before the tag is pushed:

   ```bash
   git -c gpg.ssh.allowedSignersFile=.github/allowed_signers verify-tag vX.Y.Z
   git for-each-ref --format='%(taggeremail)' refs/tags/vX.Y.Z
   ```

   The tags up to v2.0.1 were made under an earlier address, with the same
   key.
4. `release.yaml` refuses a tag that is lightweight, unsigned, signed by a
   key the list on `main` does not hold, neither on `main` nor on the
   release branch of its own X.Y, not the workspace version, or without a
   dated section in the tagged commit's `CHANGELOG.md`. Then, for
   `ghcr.io/serpe-nt/kage` and
   `ghcr.io/serpe-nt/kage-browser-chromium`, it builds the image, scans it
   with Trivy, pushes it by digest only, checks that the pushed image has the
   scanned one's layers (`scripts/check-pushed-layers.sh`, from the
   registry's description of the image, without pulling it back), signs it by digest with cosign (keyless: the signature is made under the workflow's own identity, from
   GitHub's OIDC token, and is recorded in Sigstore's transparency log), and
   attests its SLSA build provenance and its CycloneDX SBOM to the digest.
   Only when both images passed every step does the `tags` job give each
   its tags: `X.Y.Z`, `X.Y` where no version of that X.Y is higher, and
   `latest` where none is at all. It checks that every tag names the signed
   digest (`scripts/check-tag-digest.sh`), and asks for up to a minute for each,
   as the registry may show a tag late. The GitHub release has each digest and
   each SBOM.
   Which version is the highest is asked when the tags move, so "Re-run
   failed jobs" on an older release leaves a newer one's tags alone.
   A release whose image fails a step moves no tag of either image and
   has no GitHub release; its version tag stays where it is (D52), and
   the fix ships as the next patch version, as 2.0.3's refused image did
   in 2.0.4.
5. Open a follow-up pull request that brings the head of
   `deploy/compose.yaml` to the release: the version, twice (the text and the
   `git checkout`), and the digests of the two images, which exist only now.

### A fix of a released version

[SECURITY.md](../../SECURITY.md) says which release lines get fixes. While
`main` is past X.Y, a fix of it is released from `release/X.Y`
([ADR 0025](../adr/0025-release-branches.md)):

1. Where the branch does not exist yet, make it at the last tag of X.Y, and
   protect it before its first pull request: the commands of "Branch
   protection on `main`" with `release%2FX.Y` for `main`, and a ruleset with
   the rules of "Main safety" for `refs/heads/release/X.Y`.

   ```bash
   git push origin 'vX.Y.Z^{commit}:refs/heads/release/X.Y'
   ```
2. The fix, the version and its section of `CHANGELOG.md` go in by a pull
   request against `release/X.Y`. A branch from before ADR 0025 takes
   `release.yaml`, `scripts/check-release-tag.sh`,
   `scripts/check-pushed-layers.sh` and `scripts/check-tag-digest.sh` from
   `main` with it: the workflow runs as
   the tagged commit has it. A branch of 2.1 or older also leaves out that
   workflow's step "The patched crates in the SBOM": it has neither the
   patches nor the script.
3. `ci` does not run on the merge commit: it runs on pushes to `main` alone.
   The pull request's own run counts, where the merge has the very tree it
   ran on:

   ```bash
   git diff --exit-code <head of the pull request> origin/release/X.Y
   gh workflow run nightly-live.yaml --ref release/X.Y -f suite=load
   ```
4. Tag the merge commit and go on as above from step 3. The digests go into
   `deploy/compose.yaml` on `main` where the version is the highest one.
5. The fix and the version's section of the changelog go to `main` by a pull
   request of their own.

Only the `images` job of `release.yaml` holds `id-token: write` and
`attestations: write`; no job holds a signing key, and no repository secret
is needed to release.

Verify an image before it is run, for the tag `vX.Y.Z` and the digest of
its release:

```bash
cosign verify ghcr.io/serpe-nt/kage@sha256:<digest> \
  --certificate-identity "https://github.com/Serpe-nt/Kage/.github/workflows/release.yaml@refs/tags/vX.Y.Z" \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
gh attestation verify oci://ghcr.io/serpe-nt/kage@sha256:<digest> \
  --repo Serpe-nt/Kage --signer-workflow Serpe-nt/Kage/.github/workflows/release.yaml
gh attestation verify oci://ghcr.io/serpe-nt/kage@sha256:<digest> \
  --repo Serpe-nt/Kage --predicate-type https://cyclonedx.org/bom
```

The same three for `ghcr.io/serpe-nt/kage-browser-chromium`.

The Firefox sidecar image is not published (ADR 0008, outcome of M5): the
Camoufox build it unpacks bundles Microsoft's and Apple's font files, and a
public image would redistribute them. An operator builds it where it runs
(`just build-images`); CI builds and scans it on every pull request.
Repository secrets: `KAGE_WEBSHARE_API_KEY` and `KAGE_SECRETS_MASTER_KEY`
for the live suite only. Repository variables: `KAGE_LIVE_ENABLED`,
`KAGE_LIVE_EXPECT_PROXIES`, `KAGE_LIVE_ENGINES`.
