# Kage task runner: every dev and CI command is a target here (spec §4).
#
# Recipes need bash and Docker, so run them on Linux, in WSL2 or in a
# devcontainer. Install `just` itself first, then run `just setup`.

set shell := ["bash", "-euo", "pipefail", "-c"]

# --- Pinned tools (docs/versions.md) -----------------------------------------

cargo_deny_version := "0.20.2"
cargo_audit_version := "0.22.2"
cargo_llvm_cov_version := "0.9.1"
cargo_cyclonedx_version := "0.5.9"
cargo_mutants_version := "27.1.0"

# Installed by `setup-sqlx`, not through `rust_tools`: it is built with rustls
# and Postgres only, which no prebuilt binary offers.
sqlx_cli_version := "0.9.1"

# `tool@version,...` for taiki-e/install-action in CI: `just --evaluate rust_tools`.
rust_tools := "cargo-deny@" + cargo_deny_version + ",cargo-audit@" + cargo_audit_version + ",cargo-llvm-cov@" + cargo_llvm_cov_version + ",cargo-cyclonedx@" + cargo_cyclonedx_version + ",cargo-mutants@" + cargo_mutants_version

# The longest one end-to-end script may take (a `timeout` duration): the
# slowest, tests/e2e/crawl.sh, took 5.5 minutes on a GitHub runner
# (run 41752925582 on 2026-11-04).
e2e_bound := "20m"

# The end-to-end scripts (tests/e2e/<name>.sh), in the order `test-e2e` runs
# them. CI splits them over the legs of its `e2e` job.
e2e_scripts := "smoke fetch direct guard declared pool api jobs crawl extract field echo observability load"

# Scanners run from images pinned by digest, so no host install is needed.
gitleaks_image := "ghcr.io/gitleaks/gitleaks:v8.30.1@sha256:c00b6bd0aeb3071cbcb79009cb16a60dd9e0a7c60e2be9ab65d25e6bc8abbb7f"
trivy_image := "ghcr.io/aquasecurity/trivy:0.75.0@sha256:af6acf9a6b85dfe389a1941505c0ce9efef52a4719635e1a962f022a3d855daa"
# The Prometheus of the observability profile (deploy/compose.observability.yaml),
# for promtool; the two pins move together.
prometheus_image := "prom/prometheus:v3.13.4-distroless@sha256:f11bbfb615cf24aa9ef28d2cb527ef81e3bcaa1a0ff13c0ec5b11edd9b351bdc"
syft_image := "ghcr.io/anchore/syft:v1.54.1@sha256:3eb5379ba7b409c3f4069b686110527af0c47df993fa5c10d13e7cf34f49b1aa"

# --- Project settings --------------------------------------------------------

compose := "docker compose --file deploy/compose.yaml"

# Image tags built by `build-images`; they match the defaults in deploy/compose.yaml.
images := "kage:dev kage-browser-chromium:dev kage-browser-firefox:dev"

# Those a release publishes, and so the only ones that may leave the machine
# that built them: the Firefox image holds fonts nobody may pass on (ADR
# 0008), and anyone signed in to GitHub can download a CI artifact.
published_images := "kage:dev kage-browser-chromium:dev"

# Spec §21: these crates must keep at least this line coverage. kage-store
# joined the list in M1, kage-http in M3, kage-browser in M4,
# kage-persona in M6 and kage-scheduler in M7
# (docs/02-plan.md, acceptance of each). The sidecar gates (contract,
# engine-core, engine-chromium, server) live in sidecar/vitest.config.ts.
cov_gated_crates := "kage-core,kage-store,kage-proxy,kage-http,kage-browser,kage-persona,kage-scheduler,kage-api,kage-crawl,kage-extract"
cov_min_lines := "80"

# sqlx checks every query at compile time against the committed data in
# .sqlx/, never against a live database. `sqlx-prepare` regenerates it.
export SQLX_OFFLINE := "true"

# Base of the commit range checked by `commits`.
base_ref := env("KAGE_BASE_REF", "origin/main")

# List the available targets.
default:
    @just --list --unsorted

# --- Setup -------------------------------------------------------------------

# Install toolchains, pnpm deps, the pinned browsers, git hooks and local dev secrets.
setup: setup-rust setup-sqlx setup-node setup-chrome setup-camoufox setup-hooks setup-env patched-crates

# Derive the two crates every Rust build uses with a patch of Kage's
# (patches/, ADR 0022): http2, and the BoringSSL tree of btls-sys, each from
# the tarball Cargo.lock pins. `.cargo/config.toml` names both; a build
# without them fails. What is already derived from the same tarball and
# patches is kept.
patched-crates:
    scripts/http2-source.sh > /dev/null
    scripts/boringssl-source.sh > /dev/null

# Install the pinned Rust toolchain and cargo tools.
setup-rust:
    #!/usr/bin/env bash
    set -euo pipefail
    rustup toolchain install
    IFS=',' read -ra tools <<< "{{ rust_tools }}"
    for tool in "${tools[@]}"; do
        name="${tool%@*}"
        version="${tool#*@}"
        if cargo install --list | grep -q "^${name} v${version}:"; then
            echo "${name} ${version} is already installed"
        elif cargo binstall --version > /dev/null 2>&1; then
            cargo binstall --no-confirm "${name}@${version}"
        else
            cargo install --locked "${name}@${version}"
        fi
    done

# Install the pinned sqlx-cli, built with rustls and Postgres support only.
setup-sqlx:
    #!/usr/bin/env bash
    set -euo pipefail
    if cargo install --list | grep -q "^sqlx-cli v{{ sqlx_cli_version }}:"; then
        echo "sqlx-cli {{ sqlx_cli_version }} is already installed"
    else
        cargo install --locked "sqlx-cli@{{ sqlx_cli_version }}" \
            --no-default-features --features rustls,postgres
    fi

# Install the pinned pnpm, the sidecar dependencies, and those of the API
# test client (a project of its own: tests/api-client/pnpm-workspace.yaml).
setup-node:
    command -v pnpm > /dev/null || corepack enable pnpm
    cd sidecar && pnpm install --frozen-lockfile
    cd tests/api-client && pnpm install --frozen-lockfile

# Install the pinned Chrome, Xvfb and Mesa: what the Chromium engine's tests
# start. The version is the one the chromium image is built with. Uses sudo
# when not root; does nothing when everything is there already.
setup-chrome:
    scripts/setup-chrome.sh

# Install the pinned Camoufox build, Xvfb, setxkbmap, Mesa and the libraries
# a Firefox needs: what the Firefox engine's tests start. The build is the
# one the firefox image is built with, unpacked into /opt/camoufox (or
# KAGE_CAMOUFOX_DIR) and given Kage's changes of the driver (ADR 0021), which
# needs node; KAGE_CAMOUFOX_ARCHIVE keeps its archive between runs. Uses
# sudo when not root; does nothing when everything is there already.
setup-camoufox:
    scripts/setup-camoufox.sh

# Point git at the hooks in .githooks/.
setup-hooks:
    git config core.hooksPath .githooks

# Create deploy/.env with random local secrets when it is missing.
setup-env:
    scripts/dev-secrets.sh

# --- Format ------------------------------------------------------------------

# Format everything: rustfmt + prettier.
fmt:
    cargo fmt --all
    cd sidecar && pnpm run format
    cd tests/api-client && pnpm run format

# Check formatting without changing files.
fmt-check: fmt-check-rust fmt-check-node

fmt-check-rust:
    cargo fmt --all --check

fmt-check-node:
    cd sidecar && pnpm run format:check
    cd tests/api-client && pnpm run format:check

# --- Lint --------------------------------------------------------------------

# clippy -D warnings, eslint, tsc, the README's badges and figures.
lint: lint-rust lint-node lint-observability lint-docs lint-scripts

lint-rust: patched-crates
    cargo clippy --workspace --all-targets --all-features --locked -- -D warnings

# Builds first: packages type-check against each other's emitted declarations.
lint-node:
    cd sidecar && pnpm run build && pnpm run typecheck && pnpm run lint
    cd tests/api-client && pnpm run typecheck

# The observability profile: the dashboards are what
# scripts/grafana-dashboards.mjs makes and name only metrics that exist, and
# the alert rules pass their tests in the pinned Prometheus image.
lint-observability:
    node scripts/grafana-dashboards.mjs --check
    docker run --rm --volume "$PWD/deploy/prometheus:/rules:ro" --workdir /rules --entrypoint promtool {{ prometheus_image }} check rules alerts.yml
    docker run --rm --volume "$PWD/deploy/prometheus:/rules:ro" --workdir /rules --entrypoint promtool {{ prometheus_image }} test rules alerts.test.yml

# The README's badges say what the repository says: the toolchain badge is
# rust-toolchain.toml's, the licence badge the workspace's (docs/runbooks/
# repo.md, "Badges"). Its figures are what scripts/readme-figures.mjs writes
# from their sources, in both themes ("The README's figures").
lint-docs:
    node scripts/check-readme-badges.mjs
    node scripts/readme-figures.mjs --check

# Every shell script in git is executable (F198: the QA harness was 100644,
# and a script that runs another by its path fails then).
lint-scripts:
    #!/usr/bin/env bash
    set -euo pipefail
    plain="$(git ls-files --stage -- '*.sh' | awk '$1 != "100755" { print $4 }')"
    if [ -n "${plain}" ]; then
        echo "not executable in git (git update-index --chmod=+x <file>):" >&2
        echo "${plain}" >&2
        exit 1
    fi

# The sidecar contract: the committed OpenAPI document is what the zod
# schemas emit (spec §10.2, §21), and no release has another one of the same
# version, by which alone Kage knows a sidecar for its own. Whether it breaks
# an older client is asked by nobody: the two work together only with the same.
#
# The public API (spec §16, §21): its committed document
# (crates/kage-api/openapi.json) is valid OpenAPI 3.1 by a validator that is
# not Kage's, and the TypeScript client generated from it is current. That
# the document is the one the server serves is a test of kage-api.
contract-check:
    cd sidecar && pnpm --filter @kage/contract run build && pnpm --filter @kage/contract run check:openapi
    node scripts/check-contract-version.mjs
    cd tests/api-client && pnpm run build && pnpm run check

# --- Test --------------------------------------------------------------------

# Rust unit + integration tests, sidecar vitest, the gate scripts' own tests.
test: test-rust test-node test-scripts

# The store and CLI tests start Postgres in Docker (testcontainers).
test-rust: patched-crates
    cargo test --workspace --all-features --locked

# The tests of the gate scripts in scripts/ and of the field campaign's
# runner in tests/field/ (node's own runner).
test-scripts:
    node --test "scripts/*.test.mjs" "tests/field/*.test.mjs" "tests/load/*.test.mjs"

# Migrations apply from empty, are idempotent, `sqlx migrate info` is clean,
# and .sqlx/ matches the queries. Uses a throwaway Postgres in Docker.
sqlx-check: patched-crates
    scripts/check-migrations.sh

# Regenerate .sqlx/ after a query or a migration changed.
sqlx-prepare: patched-crates
    scripts/check-migrations.sh --prepare

# The engines' integration tests start the pinned browsers on Xvfb: Chrome
# (`just setup-chrome`) and Camoufox (`just setup-camoufox`). Not as root:
# Chrome refuses to sandbox itself there.
test-node: && test-api-client
    cd sidecar && pnpm run build && pnpm run test

# The API test client's own tests.
test-api-client:
    cd tests/api-client && pnpm run build && pnpm run test

# Compose-based end-to-end suite: the stack smoke test, which also opens a
# browser context in each sidecar and checks the hardening of both
# containers (Chromium since M4, Firefox since M5), then the rest in order.
#
# It passes at any hour (F154): no world's persona sleeps
# (tests/e2e/policies.sh) and the field round's sites keep their days
# where it is noon (tests/e2e/field.sh). Each script is bounded by
# `e2e_bound`: one that waits for something that never comes fails and
# takes its stack down (`timeout` signals the script and everything it
# started, and the script's own trap cleans up) instead of holding the job
# until CI cancels it. Each has a stack of its own and needs none of the
# others: `just test-e2e crawl load` runs those two.
test-e2e *names: setup-env
    #!/usr/bin/env bash
    set -euo pipefail
    for name in {{ if names == "" { e2e_scripts } else { names } }}; do
        status=0
        timeout --kill-after=2m {{ e2e_bound }} "tests/e2e/${name}.sh" || status=$?
        if [ "${status}" -eq 124 ] || [ "${status}" -eq 137 ]; then
            echo "FAIL: tests/e2e/${name}.sh did not end within {{ e2e_bound }}" >&2
        fi
        [ "${status}" -eq 0 ] || exit "${status}"
    done

# The load test's design B (M12): 200 pages under the test-only `load`
# profile, at the shipped caps, in 540 s to 720 s; about 12 minutes. Before
# a release and in the nightly, not in the PR gate (design A, under `fast`,
# is in test-e2e).
test-load: setup-env
    tests/e2e/load.sh load

# Gated live suite: needs KAGE_LIVE=1 and secrets, never runs in PR CI.
test-live: patched-crates
    tests/live/run.sh

# The field campaign's runner: one site's batch of today through the
# running campaign stack, recorded (docs/runbooks/field-campaign.md, "A
# session runs it"). It reads a real site: only with KAGE_FIELD=1 and the
# round's private files, on the owner's approval of the list, never in CI.
field index *args:
    tests/field/field.sh {{ index }} {{ args }}

# Mutation testing on kage-core: fails under a score of 70 % (spec §21, a
# gate since M7). Not part of `ci`; run it before a milestone is merged.
#
# One mutant at a time (`jobs` 1, the default) it takes about seven hours
# since M10: some 2200 mutants at about 11 s each. M7 and M10 ran it with 24
# jobs (`just mutants 24`, 89 minutes on 32 cores). Each job then works in
# its own copy of the tree with a build directory of its own, which is why
# CARGO_TARGET_DIR is unset for such a run: with one shared directory the
# jobs overwrite each other's test binary and a mutant is judged by another
# mutant's tests. The copies go to TMPDIR, about 1 GB a job. A busy machine
# turns slow tests into timeouts, and a timeout is left out of the score:
# run it with nothing else on the machine, never beside `just ci`, and with
# more than one job a test gets six times its usual time, at least two
# minutes, before it counts as hung.
mutants jobs="1": patched-crates
    #!/usr/bin/env bash
    set -euo pipefail
    flags=()
    if [ "{{ jobs }}" != "1" ]; then
        unset CARGO_TARGET_DIR
        flags=(--jobs "{{ jobs }}" --no-shuffle --timeout-multiplier 6 --minimum-test-timeout 120)
    fi
    # cargo-mutants creates its output directory but not the parent of it,
    # which a fresh checkout does not have.
    mkdir -p target
    # cargo-mutants builds copies of the tree, without the git-ignored
    # BoringSSL tree and http2: they build the ones here (ADR 0022). Only the
    # file can name another http2, so it holds the whole path meanwhile.
    export BORING_BSSL_SOURCE_PATH="${PWD}/$(scripts/boringssl-source.sh)"
    cp .cargo/config.toml target/cargo-config.toml
    trap 'cp target/cargo-config.toml .cargo/config.toml' EXIT
    sed -i "s|^paths = \[\".*\.http2/|paths = [\"${PWD}/.http2/|" .cargo/config.toml
    # cargo-mutants exits non-zero when any mutant survives; the score decides.
    cargo mutants --package kage-core --output target/mutants ${flags[@]+"${flags[@]}"} || true
    node scripts/check-mutation-score.mjs target/mutants/mutants.out 70

# The mutants of the lines that changed in kage-core since the base branch:
# what CI reports on a pull request. Every mutant no test catches is named;
# none fails the recipe, a baseline whose tests fail does.
mutants-diff: patched-crates
    #!/usr/bin/env bash
    set -euo pipefail
    mkdir -p target
    git diff "{{ base_ref }}...HEAD" -- crates/kage-core > target/mutants.diff
    if [ ! -s target/mutants.diff ]; then
        echo "nothing in crates/kage-core changed since {{ base_ref }}: no mutants"
        exit 0
    fi
    # As in `mutants`: the copies build the BoringSSL tree and the http2 here
    # (ADR 0022).
    export BORING_BSSL_SOURCE_PATH="${PWD}/$(scripts/boringssl-source.sh)"
    cp .cargo/config.toml target/cargo-config.toml
    trap 'cp target/cargo-config.toml .cargo/config.toml' EXIT
    sed -i "s|^paths = \[\".*\.http2/|paths = [\"${PWD}/.http2/|" .cargo/config.toml
    status=0
    cargo mutants --package kage-core --in-diff target/mutants.diff --output target/mutants || status=$?
    # cargo-mutants: 2 is a mutant no test catches, 3 one that timed out.
    case "${status}" in
        0 | 2 | 3) ;;
        *) exit "${status}" ;;
    esac

# --- Coverage ----------------------------------------------------------------

# Coverage reports with thresholds.
cov: cov-rust cov-node

# Runs the Rust tests instrumented, then enforces the per-crate threshold.
cov-rust: patched-crates
    mkdir -p target/coverage
    # The instrumented binaries of an older build (a CI cache of another
    # commit) would be counted too, with their own lines of the same files.
    cargo llvm-cov clean --workspace
    cargo llvm-cov --workspace --all-features --locked --no-report
    cargo llvm-cov report --lcov --output-path target/coverage/rust.lcov
    cargo llvm-cov report --json --summary-only --output-path target/coverage/rust.json
    node scripts/check-rust-coverage.mjs --min-lines {{ cov_min_lines }} --gate {{ cov_gated_crates }} --badge target/coverage/badge.json target/coverage/rust.json

cov-node:
    cd sidecar && pnpm run build && pnpm run test:coverage

# What CI runs in place of `test-node` and `cov-node`: the sidecar's suite
# once, instrumented, each project of sidecar/vitest.config.ts in a job of
# its own (`rest`, `parity-firefox-1`, ...). A part's tests and coverage go to
# sidecar/parts/; `cov-node-merge` judges the parts together.
test-node-part part:
    cd sidecar && pnpm run build && KAGE_TEST_PART="{{ part }}" pnpm exec vitest run --coverage --project "{{ part }}" --reporter=default --reporter=blob --outputFile.blob="parts/{{ part }}.json"

# The whole suite's report and the per-package coverage gates, from the
# parts in sidecar/parts/. Every project must have left one: without this
# check a part that is not there would only lower the coverage.
cov-node-merge:
    #!/usr/bin/env bash
    set -euo pipefail
    cd sidecar
    projects="$(pnpm exec vitest list --no-static-parse --json | node -e '
        const tests = JSON.parse(require("node:fs").readFileSync(0, "utf8"));
        console.log([...new Set(tests.map((test) => test.projectName))].join("\n"));')"
    for project in ${projects}; do
        [ -s "parts/${project}.json" ] || { echo "no results of the part ${project}" >&2; exit 1; }
    done
    pnpm exec vitest run --merge-reports=parts --coverage

# --- Supply chain ------------------------------------------------------------

# cargo-deny, cargo-audit, pnpm audit, the license policies of the sidecar
# and of the API test client, openssl-sys check, and that every pin of the
# workspace is used by a crate.
deny: patched-crates audit
    cargo deny --all-features --locked check
    # cargo-deny and cargo-audit see btls-sys as crates.io ships it, and
    # cargo-audit http2, which cargo-deny takes for a crate of Kage's own; what
    # Kage builds is that plus patches/ (ADR 0022). Both must derive afresh
    # from the pinned tarballs, and what is already derived here must be the
    # same to the byte.
    scripts/boringssl-source.sh --verify
    scripts/http2-source.sh --verify
    scripts/check-no-openssl.sh
    node scripts/check-workspace-pins.mjs
    node scripts/check-npm-licenses.mjs
    node scripts/check-npm-licenses.mjs tests/api-client

# cargo-audit and pnpm audit.
audit:
    cargo audit
    cd sidecar && pnpm audit --audit-level high
    cd tests/api-client && pnpm audit --audit-level high

# Secret scan with gitleaks: git history when available, else the working tree.
secrets:
    #!/usr/bin/env bash
    set -euo pipefail
    if [ -d .git ]; then
        docker run --rm --volume "$PWD:/repo:ro" --workdir /repo "{{ gitleaks_image }}" \
            git --redact --no-banner --exit-code 1 .
    else
        echo "No .git directory here (linked worktree or export): scanning files instead of history."
        docker run --rm --volume "$PWD:/repo:ro" --workdir /repo "{{ gitleaks_image }}" \
            dir --redact --no-banner --exit-code 1 .
    fi

# CycloneDX SBOMs for the Rust workspace and the sidecar, in target/sbom/.
sbom: patched-crates
    #!/usr/bin/env bash
    set -euo pipefail
    out="target/sbom"
    rm -rf "$out" && mkdir -p "$out"
    cargo cyclonedx --format json --all-features
    # cargo-cyclonedx writes next to each manifest; collect the files in one place.
    find crates -maxdepth 2 -name '*.cdx.json' -exec mv {} "$out/" \;
    # Kage's patches (ADR 0022) are invisible to cargo-cyclonedx, and so is
    # BoringSSL, bundled by btls-sys.
    node scripts/sbom-patched-crates.mjs "$out"/*.cdx.json
    docker run --rm --volume "$PWD:/repo:ro" --volume "$PWD/$out:/out" "{{ syft_image }}" \
        scan dir:/repo/sidecar --source-name kage-sidecar --output cyclonedx-json=/out/sidecar.cdx.json
    ls -1 "$out"

# --- Images ------------------------------------------------------------------

# Docker images for kage and both sidecar variants, or for the compose
# services named: `just build-images browser-firefox`.
build-images *services: setup-env
    {{ compose }} build {{ services }}

# The published images as one file, and back: CI builds them in one job and
# tests them in others, which build the Firefox image themselves.
save-images:
    mkdir -p target
    docker save {{ published_images }} | zstd -T0 --force -o target/images.tar.zst

load-images:
    zstd --decompress --stdout target/images.tar.zst | docker load

# The container hardening checklist (spec §19, §22) on both Dockerfiles and
# every compose file as Compose resolves it: digests, a non-root user,
# read-only roots, no capabilities, no new privileges, limits, healthchecks,
# loopback ports. The exceptions are in the script with their reasons.
hardening:
    node scripts/check-hardening.mjs

# The same on the built images: a non-root user, a healthcheck, and no
# setuid or setgid file.
hardening-images:
    node scripts/check-hardening.mjs --images

# Trivy scan of every image: fails on fixable HIGH or CRITICAL findings.
scan-images:
    #!/usr/bin/env bash
    set -euo pipefail
    for image in {{ images }}; do
        echo "==> trivy ${image}"
        docker run --rm \
            --volume /var/run/docker.sock:/var/run/docker.sock \
            --volume kage-trivy-cache:/root/.cache/trivy \
            --volume "$PWD/.trivyignore:/.trivyignore:ro" \
            "{{ trivy_image }}" image \
            --scanners vuln --severity HIGH,CRITICAL --ignore-unfixed \
            --ignorefile /.trivyignore --exit-code 1 --no-progress "${image}"
    done

# CycloneDX SBOM per image, in target/sbom/.
sbom-images:
    #!/usr/bin/env bash
    set -euo pipefail
    out="target/sbom"
    mkdir -p "$out"
    # syft runs as root in its container: the shell writes the files, so that
    # they are the caller's, who annotates them below.
    rm -f "$out"/image-*.cdx.json
    for image in {{ images }}; do
        name="${image%%:*}"
        docker run --rm \
            --volume /var/run/docker.sock:/var/run/docker.sock \
            "{{ syft_image }}" scan "docker:${image}" --output cyclonedx-json \
            > "$out/image-${name}.cdx.json"
    done
    # As in `sbom`, for the kage binary.
    node scripts/sbom-patched-crates.mjs "$out/image-kage.cdx.json"
    ls -1 "$out"

# --- Run ---------------------------------------------------------------------

# Postgres + sidecars in compose, kage serve natively.
dev: setup-env patched-crates
    {{ compose }} --file deploy/compose.dev.yaml up --detach --build --wait postgres browser-chromium browser-firefox
    source scripts/dev-env.sh && cargo run --package kage -- migrate
    source scripts/dev-env.sh && KAGE__SERVER__BIND=127.0.0.1:8080 cargo run --package kage -- serve

# Apply migrations to the development database (the Postgres of `just dev`).
migrate: setup-env patched-crates
    source scripts/dev-env.sh && cargo run --package kage -- migrate

# Validate the development configuration and print it with secrets redacted.
config-check: setup-env patched-crates
    source scripts/dev-env.sh && cargo run --quiet --package kage -- config check

# Regenerate the OpenAPI files. The sidecar contract is emitted from its zod
# schemas; kage-browser generates its Rust types from the result at build
# time. The public API's document is what `kage openapi` prints, from the
# Rust types of kage-api; the types of the API test client are generated
# from it.
openapi: patched-crates
    #!/usr/bin/env bash
    set -euo pipefail
    (cd sidecar && pnpm --filter @kage/contract run build && pnpm --filter @kage/contract run emit)
    # Written in one piece: a build that fails leaves the document alone.
    document="$(mktemp)"
    trap 'rm -f "${document}"' EXIT
    cargo run --quiet --locked --package kage -- openapi > "${document}"
    cp "${document}" crates/kage-api/openapi.json
    (cd tests/api-client && pnpm run build && pnpm run generate)

# Write the golden files of the extraction fixtures again
# (tests/fixtures/extract/*/golden.json: everything extraction returns for
# each page), after a change that is meant to move them. Read the
# difference before committing it; `just test` compares them byte for byte.
goldens: patched-crates
    KAGE_UPDATE_GOLDENS=1 cargo test --package kage-extract --test fixtures --locked every_page_extracts_to_its_golden_file

# Record what an engine's real browser shows the in-repo fingerprint echo
# (tests/fixtures/fingerprints/browser/): `just capture-browser-fingerprint
# firefox`. Run it when the pinned browser of that engine moves; see
# docs/runbooks/fingerprint-echo.md.
capture-browser-fingerprint engine="chromium": patched-crates
    scripts/capture-browser-fingerprint.sh {{ engine }}

# --- CI ----------------------------------------------------------------------

# Conventional-commit check on the commits a PR would add.
commits:
    #!/usr/bin/env bash
    set -euo pipefail
    if git rev-parse --verify --quiet "{{ base_ref }}^{commit}" > /dev/null; then
        scripts/check-conventional-commits.sh --range "{{ base_ref }}..HEAD"
    else
        echo "Base ref {{ base_ref }} not found: skipping the commit check (set KAGE_BASE_REF)."
    fi

# Everything a PR runs.
ci: commits fmt-check lint contract-check sqlx-check test cov deny hardening secrets sbom build-images hardening-images scan-images sbom-images test-e2e
    @echo "ci: all gates passed"
