#!/usr/bin/env bash
# try: release.yaml run dry, with a git remote of its own and stand-ins for gh, docker, cosign and the actions: v3.0.0 right and refused, 2.2.2 and 2.1.1 after it, the notes; nothing leaves
# limit: 15m
#
# No stack is started. A scratch copy of the repository gets a bare remote on
# this machine; the maintainer's steps are taken out of
# docs/runbooks/repo.md ("Releases") and typed; then the jobs of release.yaml,
# as the tagged commit has it, are run by a small runner of this try's own:
# every `run:` step with `bash -e`, in a checkout as actions/checkout leaves
# it (the pushed tag as a lightweight ref), jobs in the order of `needs`.
#
# Where this differs from the real thing:
# - the signing key is a throwaway one, its line added to
#   .github/allowed_signers on the scratch main; the tagger is
#   releaser@kage.test;
# - step 1 of "Releases" (version, changelog section) is done by sed, and
#   Cargo.lock is left as it is (nothing is built);
# - the pull requests, `ci` and the load run are not run: the commit is pushed;
# - every `uses:` step is this try's own stand-in, and so are docker (no image
#   is built, scanned or pushed), cosign and gh: see the SKIP lines.
# Left to scripts/check-release-tag.test.mjs: the script's answers by
# themselves (branches, the order of versions).
set -uo pipefail
source "${QA3}/lib.sh"

W="$(mktemp --directory)"
trap 'rm -rf "${W}"' EXIT
NO=0
# t <what> <must> <yes or empty> <got> [detail]
t() {
    NO=$((NO + 1))
    if [ "$3" = yes ]; then pass "${NO} $1 | must: $2 | got: $4"; else fail "${NO} $1 | must: $2 | got: $4" "${5:-}"; fi
}
stop() {
    fail "the try could not set itself up: $1"
    finish
}

refs_of_the_repository() { { git -C "${QA_REPO}" for-each-ref; git -C "${QA_REPO}" rev-parse HEAD; } | sha256sum; }

export HOME="${W}/home" GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null GIT_ALLOW_PROTOCOL=file
export GIT_AUTHOR_NAME=Releaser GIT_AUTHOR_EMAIL=releaser@kage.test
export GIT_COMMITTER_NAME=Releaser GIT_COMMITTER_EMAIL=releaser@kage.test
unset GH_TOKEN GITHUB_TOKEN SSH_AUTH_SOCK
BEFORE_REFS="$(refs_of_the_repository)"
mkdir -p "${HOME}/.ssh" "${W}/bin" "${W}/state"
chmod 700 "${HOME}/.ssh"

# --- the stand-ins --------------------------------------------------------

cat > "${W}/standin.cjs" << 'EOF'
// docker, cosign and gh of a dry run: a registry and releases in two files.
const fs = require('node:fs');
const { execFileSync } = require('node:child_process');
const [tool, ...args] = process.argv.slice(2);
const state = process.env.STATE;
fs.appendFileSync(`${state}/calls.log`, `${tool} ${args.join(' ')}\n`);
const read = (file, none) => (fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, 'utf8')) : none);
const registry = () => read(`${state}/registry.json`, {});
const keep = (name, value) => fs.writeFileSync(`${state}/${name}.json`, JSON.stringify(value, null, 1));
const locals = () => read(`${process.env.LOCAL}`, {});
const end = (code, text) => { console.error(`stand-in ${tool}: ${text}`); process.exit(code); };
const unknown = () => end(97, `unknown call: ${args.join(' ')}`);
function resolve(ref) {
  const at = ref.indexOf('@');
  const repo = at > 0 ? ref.slice(0, at) : ref.slice(0, ref.lastIndexOf(':'));
  const entry = registry()[repo];
  const digest = at > 0 ? ref.slice(at + 1) : entry?.tags[ref.slice(repo.length + 1)];
  const manifest = entry?.manifests[digest];
  if (!manifest) end(1, `${ref}: not found`);
  return { repo, digest, manifest };
}
if (['curl', 'wget', 'ssh', 'scp'].includes(tool)) {
  fs.appendFileSync(`${state}/leaks.log`, `${tool}\n`);
  end(98, 'this would leave the machine');
} else if (tool === 'docker' && args[0] === 'run') {
  const scanner = args.findIndex((a) => a.includes('aquasecurity/trivy:'));
  if (scanner < 0 || args[scanner + 1] !== 'image' || !args.includes('--exit-code')) unknown();
  for (let i = 0; i < scanner; i += 1) {
    if (args[i] === '--volume' && args[i + 1].includes('.trivyignore') && !fs.existsSync(args[i + 1].split(':')[0]))
      end(1, 'the .trivyignore to mount is not there');
  }
  const target = args.at(-1);
  if (!locals()[target]) end(1, `no local image ${target}`);
  const refused = fs.existsSync(`${state}/refuse`) ? fs.readFileSync(`${state}/refuse`, 'utf8').trim() : '';
  if (refused && target.startsWith(`${refused}:`)) end(1, `HIGH finding in ${target} (made up)`);
} else if (tool === 'docker' && args[0] === 'pull') {
  const ref = args.at(-1);
  keep_local(ref, resolve(ref).manifest.layers);
} else if (tool === 'docker' && args[0] === 'image' && args[1] === 'inspect') {
  const layers = locals()[args.at(-1)];
  if (!layers || args[3] !== '{{json .RootFS.Layers}}') end(1, `no local image ${args.at(-1)}`);
  console.log(JSON.stringify(layers));
} else if (tool === 'docker' && args[0] === 'buildx' && args[1] === 'imagetools' && args[2] === 'inspect') {
  const rest = args.slice(3);
  const at = rest.indexOf('--format');
  const format = at >= 0 ? rest.splice(at, 2)[1] : '';
  const found = resolve(rest[0]);
  if (format === '{{json .Manifest.Digest}}') console.log(JSON.stringify(found.digest));
  else if (format === '{{json .Image}}') console.log(JSON.stringify({ rootfs: { diff_ids: found.manifest.layers } }));
  else unknown();
} else if (tool === 'docker' && args[0] === 'buildx' && args[1] === 'imagetools' && args[2] === 'create') {
  const tags = [];
  const sources = [];
  for (let i = 3; i < args.length; i += 1) {
    if (args[i] === '--tag') tags.push(args[(i += 1)]);
    else if (args[i] === '--prefer-index=false') continue;
    else if (args[i].startsWith('-')) unknown();
    else sources.push(args[i]);
  }
  if (sources.length !== 1 || tags.length === 0) unknown();
  const { repo, digest } = resolve(sources[0]);
  const all = registry();
  for (const tag of tags) {
    if (!tag.startsWith(`${repo}:`)) end(1, `${tag} is of another repository`);
    all[repo].tags[tag.slice(repo.length + 1)] = digest;
  }
  keep('registry', all);
} else if (tool === 'cosign' && args[0] === 'sign' && args[1] === '--yes') {
  const { repo, digest } = resolve(args[2]);
  const all = registry();
  all[repo].manifests[digest].signed = true;
  keep('registry', all);
} else if (tool === 'gh' && args[0] === 'release' && args[1] === 'create') {
  const tag = args[2];
  const release = { latest: '', title: '', notes: '', assets: [] };
  let verify = false;
  for (let i = 3; i < args.length; i += 1) {
    const a = args[i];
    if (a === '--verify-tag') verify = true;
    else if (a.startsWith('--latest=')) release.latest = a.slice(9);
    else if (a === '--title') release.title = args[(i += 1)];
    else if (a === '--notes-file') release.notes = fs.readFileSync(args[(i += 1)], 'utf8');
    else if (a === '--generate-notes') continue;
    else if (a.startsWith('-')) unknown();
    else {
      if (!fs.existsSync(a)) end(1, `no file ${a}`);
      release.assets.push(a.split('/').pop());
    }
  }
  if (!process.env.GH_TOKEN) end(4, 'no token');
  if (verify) execFileSync('git', ['ls-remote', '--exit-code', '--tags', 'origin', `refs/tags/${tag}`], { stdio: 'ignore' });
  const all = read(`${state}/releases.json`, {});
  if (all[tag]) end(1, `a release of ${tag} exists`);
  all[tag] = release;
  if (release.latest === 'true') all._latest = tag;
  keep('releases', all);
} else unknown();
function keep_local(name, layers) {
  const all = locals();
  all[name] = layers;
  fs.writeFileSync(process.env.LOCAL, JSON.stringify(all));
}
EOF
for tool in docker cosign gh curl wget ssh scp; do
    printf '#!/bin/sh\nexec node "%s" %s "$@"\n' "${W}/standin.cjs" "${tool}" > "${W}/bin/${tool}"
    chmod +x "${W}/bin/${tool}"
done

# --- the runner -----------------------------------------------------------

cat > "${W}/runner.mjs" << 'EOF'
// The jobs of release.yaml, as the tagged commit has it, one after another.
// What it does not understand ends it (exit 9): nothing is passed over.
import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const [repo, origin, ref, sha, state, run, only] = process.argv.slice(2);
const { parseYaml } = await import(pathToFileURL(path.join(repo, 'scripts/yaml.mjs')));
const git = (cwd, ...a) => execFileSync('git', a, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
const wf = parseYaml(git(origin, 'show', `${sha}:.github/workflows/release.yaml`));
const result = { jobs: {}, failed: null, actions: [], emulation: null };
const outputs = {};
class Unknown extends Error {}
const hash = (text) => `sha256:${createHash('sha256').update(text).digest('hex')}`;
const read = (file, none) => (fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, 'utf8')) : none);
const note = (text) => fs.appendFileSync(`${state}/calls.log`, `${text}\n`);
const registry = () => read(`${state}/registry.json`, {});
const keep = (value) => fs.writeFileSync(`${state}/registry.json`, JSON.stringify(value, null, 1));

function expand(value, ctx) {
  if (typeof value !== 'string') return value;
  return value.replace(/\$\{\{\s*(.*?)\s*\}\}/g, (all, name) => {
    let at = ctx;
    for (const part of name.split('.')) at = at?.[part];
    if (typeof at !== 'string') throw new Unknown(`no value for ${all}`);
    return at;
  });
}
const expandAll = (map, ctx) => Object.fromEntries(Object.entries(map ?? {}).map(([k, v]) => [k, expand(v, ctx)]));

function metadata(given) {
  const version = ref.replace(/^v/, '');
  const minor = version.split('.').slice(0, 2).join('.');
  const tags = [`${given.images}:${version}`, `${given.images}:${minor}`];
  if (/latest=true/.test(given.flavor ?? '')) tags.push(`${given.images}:latest`);
  return { tags: tags.join('\n'), labels: '' };
}

const actions = {
  'actions/checkout': (given, { ws }) => {
    if (given['fetch-depth'] === 0) {
      git(run, 'clone', '--quiet', `file://${origin}`, ws);
      git(ws, 'checkout', '--quiet', '--detach', sha);
      // As actions/checkout leaves a pushed tag: the ref at the commit.
      git(ws, 'update-ref', `refs/tags/${ref}`, sha);
    } else {
      git(ws, 'init', '--quiet');
      git(ws, 'remote', 'add', 'origin', `file://${origin}`);
      git(ws, 'fetch', '--quiet', '--depth=1', '--no-tags', 'origin', `+${sha}:refs/tags/${ref}`);
      git(ws, 'checkout', '--quiet', '--detach', sha);
    }
  },
  'docker/setup-buildx-action': () => {},
  'docker/login-action': () => {},
  'sigstore/cosign-installer': () => {},
  'docker/metadata-action': (given) => metadata(given),
  'docker/build-push-action': (given, { ws, local }) => {
    if (given.context !== '.' || !fs.existsSync(path.join(ws, given.file))) throw new Error(`no ${given.file}`);
    const what = `${given.file} ${given['build-args']} ${sha}`;
    const layers = [hash(`base ${what}`), hash(`kage ${what}`)];
    if (given.load === true) {
      const all = read(local, {});
      all[given.tags] = layers;
      fs.writeFileSync(local, JSON.stringify(all));
      note(`action build-load ${given.tags}`);
      return {};
    }
    const name = /(?:^|,)name=([^,]+)/.exec(given.outputs ?? '')?.[1];
    if (!name || !/(?:^|,)push=true/.test(given.outputs)) throw new Unknown(`a build that does ${given.outputs}`);
    const digest = hash(`${name} ${what}`);
    const all = registry();
    all[name] ??= { manifests: {}, tags: {} };
    all[name].manifests[digest] = { layers };
    for (const tag of (given.tags ?? '').split('\n').filter(Boolean)) all[name].tags[tag.split(':').pop()] = digest;
    if (!/push-by-digest=true/.test(given.outputs)) note(`action build-push-not-by-digest ${name}`);
    keep(all);
    note(`action build-push ${name} ${digest}`);
    return { digest };
  },
  'actions/attest-build-provenance': (given) => attest(given, 'provenance'),
  'actions/attest-sbom': (given, { ws }) => {
    if (!fs.existsSync(path.join(ws, given['sbom-path']))) throw new Error(`no ${given['sbom-path']}`);
    attest(given, 'sbom');
  },
  'anchore/sbom-action': (given, { ws }) => {
    const [name, digest] = given.image.split('@');
    if (!registry()[name]?.manifests[digest]) throw new Error(`no image ${given.image}`);
    const components = name.endsWith('/kage')
      ? [
          { type: 'library', name: 'btls-sys', version: '0.5.6', 'bom-ref': 'a' },
          { type: 'library', name: 'http2', version: '0.5.0', 'bom-ref': 'b' },
        ]
      : [];
    const file = path.join(ws, given['output-file']);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, JSON.stringify({ bomFormat: 'CycloneDX', specVersion: '1.6', components }));
  },
  'actions/upload-artifact': (given, { ws }) =>
    fs.cpSync(path.join(ws, given.path), path.join(run, 'artifacts', given.name), { recursive: true }),
  'actions/download-artifact': (given, { ws }) => {
    const kept = path.join(run, 'artifacts');
    let names = [given.name];
    if (given.pattern) {
      if (!given.pattern.endsWith('*') || given['merge-multiple'] !== true) throw new Unknown('this download');
      names = fs.readdirSync(kept).filter((n) => n.startsWith(given.pattern.slice(0, -1)));
    }
    if (names.length === 0) throw new Error('no artifact');
    for (const n of names) fs.cpSync(path.join(kept, n), path.join(ws, given.path), { recursive: true });
  },
};
function attest(given, kind) {
  const all = registry();
  const manifest = all[given['subject-name']]?.manifests[given['subject-digest']];
  if (!manifest) throw new Error(`nothing to attest: ${given['subject-name']}`);
  manifest[kind] = true;
  keep(all);
  note(`action attest-${kind} ${given['subject-name']} ${given['subject-digest']}`);
}

function runJob(id, job, matrix, leg) {
  const base = path.join(run, `${id}-${leg}`);
  const ws = path.join(base, 'ws');
  const temp = path.join(base, 'temp');
  fs.mkdirSync(ws, { recursive: true });
  fs.mkdirSync(temp);
  const local = path.join(base, 'local.json');
  const needs = Object.fromEntries(Object.entries(outputs).map(([k, v]) => [k, { outputs: v }]));
  const ctx = {
    matrix,
    needs,
    env: {},
    steps: {},
    github: { actor: 'releaser', token: 'stand-in', ref: `refs/tags/${ref}` },
    secrets: { GITHUB_TOKEN: 'stand-in' },
  };
  ctx.env = expandAll(job.env, ctx);
  for (const [at, step] of job.steps.entries()) {
    const title = step.name ?? step.uses ?? step.id;
    const extra = Object.keys(step).filter((k) => !['name', 'id', 'uses', 'with', 'run', 'env', 'if'].includes(k));
    if (extra.length > 0) throw new Unknown(`a step with ${extra}`);
    if (step.if !== undefined) {
      const m = /^matrix\.(\w+) == '([^']*)'$/.exec(step.if);
      if (!m) throw new Unknown(`the condition ${step.if}`);
      if (matrix[m[1]] !== m[2]) continue;
    }
    let log = '';
    try {
      let out = {};
      if (step.uses) {
        const action = step.uses.split('@')[0];
        if (!actions[action]) throw new Unknown(`the action ${action}`);
        result.actions.push(action);
        out = actions[action](expandAll(step.with, ctx), { ws, local }) ?? {};
      } else {
        const script = path.join(temp, `step-${at}.sh`);
        const output = path.join(temp, `output-${at}`);
        const summary = path.join(temp, 'summary');
        fs.writeFileSync(script, expand(step.run, ctx));
        fs.writeFileSync(output, '');
        const env = {
          PATH: process.env.PATH,
          HOME: process.env.HOME,
          GIT_CONFIG_NOSYSTEM: '1',
          GIT_CONFIG_GLOBAL: '/dev/null',
          GIT_ALLOW_PROTOCOL: 'file',
          STATE: state,
          LOCAL: local,
          GITHUB_REF_NAME: ref,
          GITHUB_SHA: sha,
          GITHUB_REPOSITORY: 'Serpe-nt/Kage',
          GITHUB_REPOSITORY_OWNER: 'Serpe-nt',
          GITHUB_OUTPUT: output,
          GITHUB_STEP_SUMMARY: summary,
          RUNNER_TEMP: temp,
          ...ctx.env,
          ...expandAll(step.env, ctx),
        };
        const done = spawnSync('bash', ['-e', script], { cwd: ws, env, encoding: 'utf8', timeout: 60000 });
        log = `${done.stdout}${done.stderr}`;
        if (done.status !== 0) throw new Error(`exit ${done.status}`);
        out = Object.fromEntries(
          fs.readFileSync(output, 'utf8').split('\n').filter(Boolean).map((l) => [l.slice(0, l.indexOf('=')), l.slice(l.indexOf('=') + 1)]),
        );
      }
      if (step.id) ctx.steps[step.id] = { outputs: out };
    } catch (error) {
      if (error instanceof Unknown) throw error;
      const tail = `${log}${error.stderr ?? ''}${error.message}`.trim().split('\n').slice(-12).join('\n');
      result.failed = { job: id, leg: matrix.name ?? '', step: title, log: tail };
      return false;
    }
  }
  if (job.outputs) outputs[id] = expandAll(job.outputs, ctx);
  return true;
}

try {
  for (const [id, job] of Object.entries(wf.jobs)) {
    const needs = [].concat(job.needs ?? []);
    if (needs.some((n) => !(n in result.jobs) && !only)) throw new Unknown(`${id} before what it needs`);
    if ((only && id !== only) || needs.some((n) => result.jobs[n] !== 'success')) {
      result.jobs[id] = 'skipped';
      continue;
    }
    const matrix = job.strategy?.matrix;
    let legs = [{}];
    if (matrix?.include && Object.keys(matrix).length === 1) legs = matrix.include;
    else if (matrix?.name && Object.keys(matrix).length === 1) legs = matrix.name.map((name) => ({ name }));
    else if (matrix) throw new Unknown('this matrix');
    result.jobs[id] = 'success';
    for (const [leg, values] of legs.entries()) {
      if (!runJob(id, job, values, leg)) {
        result.jobs[id] = 'failure';
        break;
      }
    }
  }
} catch (error) {
  result.emulation = error.message;
}
fs.writeFileSync(path.join(run, 'result.json'), JSON.stringify(result, null, 1));
process.exit(result.emulation ? 9 : 0);
EOF

# --- the scratch repository and its remote --------------------------------

ssh-keygen -q -t ed25519 -N '' -C releaser@kage.test -f "${HOME}/.ssh/kage_release_signing_ed25519" || stop "no key"
ssh-keygen -q -t ed25519 -N '' -C other@kage.test -f "${HOME}/.ssh/unlisted" || stop "no second key"

ORIGIN="${W}/origin.git"
WORK="${W}/work"
git init --quiet --bare --initial-branch=main "${ORIGIN}" || stop "no remote"
git -C "${ORIGIN}" config uploadpack.allowAnySHA1InWant true
git clone --quiet "file://${QA_REPO}" "${WORK}" || stop "no clone of the repository"
cd "${WORK}" || stop "no work folder"
git checkout --quiet -B main HEAD
git remote set-url origin "file://${ORIGIN}"
git config user.email releaser@kage.test
for tag in v2.1.0 v2.2.1; do
    git rev-parse --quiet --verify "refs/tags/${tag}" > /dev/null || stop "the clone has no tag ${tag}"
done
git tag --list 'v3.*' 'v2.2.2' 'v2.1.1' | xargs --no-run-if-empty git tag --delete > /dev/null

# bump <version>: step 1 of "Releases", as one commit.
bump() {
    sed --in-place "/^\[workspace\.package\]/,/^\[/s/^version = \".*\"\$/version = \"$1\"/" Cargo.toml
    sed --in-place "0,/^## \[Unreleased\]\$/s//## [Unreleased]\n\n## [$1] - $(date --utc +%F)/" CHANGELOG.md
    grep --quiet "^version = \"$1\"\$" Cargo.toml || stop "the version $1 was not set"
    git commit --quiet --all --message "chore: release $1"
}
echo "releaser@kage.test namespaces=\"git\" $(cut -d ' ' -f 1,2 "${HOME}/.ssh/kage_release_signing_ed25519.pub")" >> .github/allowed_signers
git commit --quiet --all --message "chore: the key of a dry run"
BEFORE_BUMP="$(git rev-parse HEAD)"
bump 3.0.0
C300="$(git rev-parse HEAD)"
git push --quiet origin main --tags || stop "the push to the scratch remote"
git push --quiet origin 'v2.2.1^{commit}:refs/heads/release/2.2' || stop "release/2.2"

# The blocks of the runbook.
runbook_block() {
    awk -v want="$1" '
        /^ *```bash *$/ { on = 1; text = ""; indent = index($0, "`") - 1; next }
        on && /^ *``` *$/ { on = 0; if (index(text, want)) { printf "%s", text; exit } next }
        on { text = text substr($0, indent + 1) "\n" }' "${QA_REPO}/docs/runbooks/repo.md"
}
TAG_BLOCK="$(runbook_block 'git tag --sign')"
BRANCH_BLOCK="$(runbook_block 'refs/heads/release/X.Y')"
[ -n "${TAG_BLOCK}" ] && [ -n "${BRANCH_BLOCK}" ] || stop "the blocks of docs/runbooks/repo.md were not found"
# tag_as_documented <version> <commit>: the block of step 3, typed.
tag_as_documented() {
    local text="${TAG_BLOCK//X.Y.Z/$1}"
    text="${text//<merge commit>/$2}"
    bash -e -c "${text}" > "${W}/tag.log" 2>&1
}
# as_step_3_checks <tag>: the check before a push that step 3 names.
as_step_3_checks() { git -c gpg.ssh.allowedSignersFile=.github/allowed_signers verify-tag "$1" > /dev/null 2>&1; }

RUNS_MADE=0
# start_release <tag> [only job]: the workflow for that tag, as the push would start it.
start_release() {
    RUNS_MADE=$((RUNS_MADE + 1))
    RUN="${W}/run${RUNS_MADE}"
    mkdir -p "${RUN}"
    local commit
    commit="$(git rev-parse "refs/tags/$1^{commit}")"
    if ! PATH="${W}/bin:${PATH}" STATE="${W}/state" timeout 300 node "${W}/runner.mjs" \
        "${QA_REPO}" "${ORIGIN}" "$1" "${commit}" "${W}/state" "${RUN}" ${2:+"$2"} > "${RUN}/runner.log" 2>&1; then
        cat "${RUN}/result.json" "${RUN}/runner.log" 2> /dev/null | head -c 2000
        stop "the runner could not follow release.yaml for $1"
    fi
    jq --raw-output '.actions[]' "${RUN}/result.json" >> "${W}/actions"
}
jobs_of() { jq --raw-output '.jobs | "\(.verify) \(.images) \(.tags) \(.publish)"' "${RUN}/result.json"; }
failed_at() { jq --raw-output 'if .failed then "\(.failed.job) \(.failed.leg): \(.failed.step)" else "nothing failed" end' "${RUN}/result.json"; }
failed_log() { jq --raw-output '.failed.log // ""' "${RUN}/result.json"; }
registry() { cat "${W}/state/registry.json" 2> /dev/null || echo '{}'; }
releases() { cat "${W}/state/releases.json" 2> /dev/null || echo '{}'; }
tags_in_registry() { registry | jq --compact-output 'to_entries | map(.key as $k | .value.tags | keys | map("\($k | split("/") | last):\(.)")) | add // []'; }
digest_of() { registry | jq --raw-output --arg r "ghcr.io/serpe-nt/$1" --arg t "$2" '.[$r].tags[$t] // "none"'; }
drop_tag() { git tag --delete "$1" > /dev/null; git push --quiet origin ":refs/tags/$1"; }
yes_if() { if "$@"; then echo yes; fi; }

# refused <what> <tag> <step that has to refuse>: then the tag is taken away.
refused() {
    local before_tags before_releases ok='' got
    before_tags="$(registry | sha256sum)"
    before_releases="$(releases | sha256sum)"
    start_release "$2"
    got="$(jobs_of); $(failed_at)"
    if [ "$(jobs_of)" = "failure skipped skipped skipped" ] && [[ "$(failed_at)" == *"$3"* ]] \
        && [ "${before_tags}" = "$(registry | sha256sum)" ] && [ "${before_releases}" = "$(releases | sha256sum)" ]; then
        ok=yes
    fi
    t "$1" "refused at '$3', nothing built, pushed, tagged or released" "${ok}" "${got}" "$(failed_log)"
    [ -z "${ok}" ] || note "it says: $(failed_log | tail -n 3 | tr '\n' ' ' | cut -c 1-200)"
    drop_tag "$2"
}

# --- v3.0.0 refused ---------------------------------------------------------

git tag v3.0.0 "${C300}" && git push --quiet origin v3.0.0
refused "v3.0.0, lightweight" v3.0.0 'signed by a key'

git tag --annotate --message "Kage 3.0.0" v3.0.0 "${C300}" && git push --quiet origin v3.0.0
t "step 3's check of an unsigned tag before it is pushed" "fails" "$(as_step_3_checks v3.0.0 || echo yes)" "verify-tag $(as_step_3_checks v3.0.0 && echo passes || echo fails)"
refused "v3.0.0, annotated and not signed" v3.0.0 'signed by a key'

git -c gpg.format=ssh -c user.signingkey="${HOME}/.ssh/unlisted" tag --sign --message "Kage 3.0.0" v3.0.0 "${C300}" && git push --quiet origin v3.0.0
refused "v3.0.0, signed by a key main does not list" v3.0.0 'signed by a key'

git checkout --quiet -b side "${C300}"
git commit --quiet --allow-empty --message "not merged" && git push --quiet origin side
tag_as_documented 3.0.0 "$(git rev-parse HEAD)" || stop "the block of step 3: $(tail -n 3 "${W}/tag.log")"
git checkout --quiet main
refused "v3.0.0, on a branch that is neither main nor release/3.0" v3.0.0 'on main or on its release branch'

git checkout --quiet -B wrong 'v2.2.1^{commit}'
bump 3.0.0
git push --quiet origin HEAD:refs/heads/release/2.2
tag_as_documented 3.0.0 "$(git rev-parse HEAD)" || stop "the block of step 3: $(tail -n 3 "${W}/tag.log")"
git checkout --quiet main
refused "v3.0.0, on release/2.2, another version's branch" v3.0.0 'on main or on its release branch'
git push --quiet --force origin 'v2.2.1^{commit}:refs/heads/release/2.2'

tag_as_documented 3.0.0 "${BEFORE_BUMP}" || stop "the block of step 3: $(tail -n 3 "${W}/tag.log")"
refused "v3.0.0 on the commit before the version was set" v3.0.0 'workspace version'

tag_as_documented 3.0.1 "${C300}" || stop "the block of step 3: $(tail -n 3 "${W}/tag.log")"
refused "v3.0.1 on the commit of version 3.0.0" v3.0.1 'workspace version'

# --- v3.0.0 with an image the scan refuses, then right ----------------------

typed=''
if tag_as_documented 3.0.0 "${C300}"; then typed=yes; fi
t "the block of step 3, typed for 3.0.0" "a signed annotated tag on the remote" \
    "$(yes_if test "${typed}" = yes -a "$(git -C "${ORIGIN}" cat-file -t refs/tags/v3.0.0 2> /dev/null)" = tag)" \
    "exit $([ -n "${typed}" ] && echo 0 || echo 'not 0'), $(git -C "${ORIGIN}" cat-file -t refs/tags/v3.0.0 2> /dev/null || echo 'no tag')" \
    "$(tail -n 5 "${W}/tag.log")"
t "step 3's check of the right tag" "passes" "$(yes_if as_step_3_checks v3.0.0)" "verify-tag $(as_step_3_checks v3.0.0 && echo passes || echo fails)"

echo kage-browser-chromium > "${W}/state/refuse"
start_release v3.0.0
t "v3.0.0 while the scan refuses the Chromium image" "no tag of either image, no release" \
    "$(yes_if test "$(jobs_of)" = "success failure skipped skipped" -a "$(tags_in_registry)" = "[]" -a "$(releases)" = '{}')" \
    "$(jobs_of); $(failed_at); tags $(tags_in_registry); releases $(releases | jq --compact-output keys)" "$(failed_log)"
rm -f "${W}/state/refuse" "${W}/state/registry.json" "${W}/state/releases.json"

: > "${W}/state/calls.log"
start_release v3.0.0
t "v3.0.0, right" "all four jobs succeed" "$(yes_if test "$(jobs_of)" = "success success success success")" \
    "$(jobs_of); $(failed_at)" "$(failed_log)"
want='["kage-browser-chromium:3.0","kage-browser-chromium:3.0.0","kage-browser-chromium:latest","kage:3.0","kage:3.0.0","kage:latest"]'
t "the tags of v3.0.0" "3.0.0, 3.0 and latest of both images, and no other" \
    "$(yes_if test "$(tags_in_registry | jq --compact-output sort)" = "$(jq --compact-output sort <<< "${want}")")" "$(tags_in_registry)"
K300="$(digest_of kage 3.0.0)"
B300="$(digest_of kage-browser-chromium 3.0.0)"
done_to() { registry | jq --raw-output --arg r "ghcr.io/serpe-nt/$1" --arg d "$2" '.[$r].manifests[$d] | [if .signed then "signed" else empty end, if .provenance then "provenance" else empty end, if .sbom then "sbom" else empty end] | join(",")'; }
one_digest() { [ "$(digest_of "$1" 3.0)" = "$2" ] && [ "$(digest_of "$1" latest)" = "$2" ] && [ "$(done_to "$1" "$2")" = "signed,provenance,sbom" ]; }
t "what the tags of v3.0.0 name" "one digest per image, signed, with provenance and SBOM" \
    "$(one_digest kage "${K300}" && one_digest kage-browser-chromium "${B300}" && echo yes)" \
    "kage $(done_to kage "${K300}"); chromium $(done_to kage-browser-chromium "${B300}")"
first_tag="$(grep --line-number 'imagetools create' "${W}/state/calls.log" | head -n 1 | cut -d : -f 1)"
last_attest="$(grep --line-number --extended-regexp '^(cosign sign|action attest)' "${W}/state/calls.log" | tail -n 1 | cut -d : -f 1)"
t "when the first tag is set" "after both images were signed and attested; both pushed by digest only" \
    "$(yes_if test -n "${first_tag}" -a -n "${last_attest}" -a "${first_tag:-0}" -gt "${last_attest:-0}" -a "$(grep --count 'not-by-digest' "${W}/state/calls.log")" = 0)" \
    "first tag at call ${first_tag:-none}, last signature or attestation at ${last_attest:-none}"

notes="$(releases | jq --raw-output '."v3.0.0".notes // ""')"
digests_named() { grep --quiet --fixed-strings --line-regexp "ghcr.io/serpe-nt/kage@$1" <<< "${notes}" && grep --quiet --fixed-strings --line-regexp "ghcr.io/serpe-nt/kage-browser-chromium@$2" <<< "${notes}"; }
t "the notes of v3.0.0" "both digests that were signed, each as the line KAGE_IMAGE takes" \
    "$(yes_if digests_named "${K300}" "${B300}")" "$(grep --count '@sha256:' <<< "${notes}") digest lines" "${notes}"
assets="$(releases | jq --compact-output '."v3.0.0".assets // [] | sort')"
t "what the release of v3.0.0 has" "each digest and each SBOM, marked latest, nothing of Firefox" \
    "$(yes_if test "$(jq length <<< "${assets}")" = 4 -a "$(releases | jq --raw-output '."v3.0.0".latest')" = true -a "$(registry | jq 'keys | map(select(test("firefox"))) | length')" = 0 -a "$(jq 'map(select(test("cdx.json$"))) | length' <<< "${assets}")" = 2)" \
    "${assets}, latest=$(releases | jq --raw-output '."v3.0.0".latest')"
note "the notes, as they would stand (GitHub adds its own list of changes):"
sed 's/^/     > /' <<< "${notes}"

# --- the tagger's address ---------------------------------------------------

bump 3.0.1
git push --quiet origin main
if ! GIT_COMMITTER_EMAIL=someone@elsewhere.test tag_as_documented 3.0.1 "$(git rev-parse HEAD)"; then
    stop "the block of step 3: $(tail -n 3 "${W}/tag.log")"
fi
start_release v3.0.1 verify
t "a tag by the listed key under another e-mail address (repo.md, step 3)" "refused" \
    "$(yes_if test "$(jq --raw-output .jobs.verify "${RUN}/result.json")" = failure)" \
    "verify $(jq --raw-output .jobs.verify "${RUN}/result.json"); step 3's own check $(as_step_3_checks v3.0.1 && echo passes || echo fails)"
drop_tag v3.0.1

# --- 2.2.2 afterwards -------------------------------------------------------

# fix_release <version> <X.Y>: what follows the fix on release/X.Y, and the checks.
fix_release() {
    local v="$1" line="$2" ok='' k b
    bump "${v}"
    git push --quiet origin "HEAD:refs/heads/release/${line}"
    tag_as_documented "${v}" "$(git rev-parse HEAD)" || stop "the block of step 3: $(tail -n 3 "${W}/tag.log")"
    start_release "v${v}"
    t "v${v} from release/${line}, after 3.0.0" "all four jobs succeed" \
        "$(yes_if test "$(jobs_of)" = "success success success success")" "$(jobs_of); $(failed_at)" "$(failed_log)"
    k="$(digest_of kage "${v}")"
    b="$(digest_of kage-browser-chromium "${v}")"
    [ "${k}" != none ] && [ "${b}" != none ] && [ "$(digest_of kage "${line}")" = "${k}" ] \
        && [ "$(digest_of kage-browser-chromium "${line}")" = "${b}" ] && ok=yes
    t "the tags of v${v}" "${v} and ${line} of both images" "${ok}" "$(tags_in_registry)"
    ok=''
    [ "$(digest_of kage latest)" = "${K300}" ] && [ "$(digest_of kage-browser-chromium latest)" = "${B300}" ] \
        && [ "$(digest_of kage 3.0)" = "${K300}" ] && [ "$(releases | jq --raw-output ._latest)" = v3.0.0 ] && ok=yes
    t "latest after v${v}" "stays on 3.0.0, for the images and for the release" "${ok}" \
        "images $([ "$(digest_of kage latest)" = "${K300}" ] && echo 'on 3.0.0' || echo moved), release $(releases | jq --raw-output ._latest)"
    notes="$(releases | jq --raw-output --arg t "v${v}" '.[$t].notes // ""')"
    t "the notes of v${v}" "both digests of ${v}" "$(yes_if digests_named "${k}" "${b}")" \
        "$(grep --count '@sha256:' <<< "${notes}") digest lines, latest=$(releases | jq --raw-output --arg t "v${v}" '.[$t].latest // "no release"')"
}

# release/2.2 is there; it begins at v2.2.1 and has its own release.yaml.
git fetch --quiet origin
git checkout --quiet -B fix-2.2 origin/release/2.2
fix_release 2.2.2 2.2

# A line from before ADR 0025, as the runbook says: the branch at its last tag,
# with release.yaml and check-release-tag.sh from main.
git checkout --quiet main
text="${BRANCH_BLOCK//X.Y.Z/2.1.0}"
text="${text//X.Y/2.1}"
made=''
if bash -e -c "${text}" > "${W}/branch.log" 2>&1; then made=yes; fi
t "the block that makes release/X.Y, typed for 2.1" "the branch at v2.1.0" \
    "$(yes_if test "${made}" = yes -a "$(git -C "${ORIGIN}" rev-parse refs/heads/release/2.1 2> /dev/null)" = "$(git rev-parse 'v2.1.0^{commit}')")" \
    "$([ -n "${made}" ] && echo made || echo 'not made')" "$(tail -n 3 "${W}/branch.log")"
git fetch --quiet origin
git checkout --quiet -B fix-2.1 origin/release/2.1
git checkout main -- .github/workflows/release.yaml scripts/check-release-tag.sh
git commit --quiet --all --message "ci: take the release from main"
fix_release 2.1.1 2.1
git checkout --quiet main

# --- who may sign, and nothing leaves ---------------------------------------

cat > "${W}/rights.mjs" << 'EOF'
import fs from 'node:fs';
import { pathToFileURL } from 'node:url';
const { parseYaml } = await import(pathToFileURL(`${process.argv[2]}/scripts/yaml.mjs`));
const text = fs.readFileSync(`${process.argv[2]}/.github/workflows/release.yaml`, 'utf8');
const jobs = Object.entries(parseYaml(text).jobs);
const may = (right) => jobs.filter(([, j]) => j.permissions?.[right] === 'write').map(([n]) => n).join(',');
const secrets = [...new Set([...text.matchAll(/secrets\.(\w+)/g)].map((m) => m[1]))].join(',');
console.log(`id-token: ${may('id-token')}; attestations: ${may('attestations')}; secrets: ${secrets}`);
EOF
rights="$(node "${W}/rights.mjs" "${QA_REPO}")"
t "rights and secrets of release.yaml" "only images may sign and attest; no secret of the repository" \
    "$(yes_if test "${rights}" = "id-token: images; attestations: images; secrets: GITHUB_TOKEN")" "${rights}"

t "nothing leaves" "no call of curl, wget or ssh; git allowed to files alone" \
    "$(yes_if test ! -e "${W}/state/leaks.log")" "$(cat "${W}/state/leaks.log" 2> /dev/null | wc -l) calls"
t "the repository the try came from" "its refs and HEAD are as before" \
    "$(yes_if test "${BEFORE_REFS}" = "$(refs_of_the_repository)")" "$([ "${BEFORE_REFS}" = "$(refs_of_the_repository)" ] && echo unchanged || echo changed)"

while read -r action; do
    skip "the action ${action}: a stand-in of this try's, the real one was not run"
done < <(sort --unique "${W}/actions")
skip "docker: no image was built, scanned, pushed or tagged; cosign signed nothing; gh made no release on GitHub"
skip "cosign verify and gh attestation verify of repo.md: they need Sigstore and GitHub"
skip "the ci run, the load run of nightly-live.yaml, the protection of release/X.Y and GitHub's own trigger and permissions"
finish
