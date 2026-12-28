// Tests of the shell scripts CI and the QA harness lean on, with stand-ins
// for the commands they call: nothing here installs, pushes or starts
// anything (F275, F284).
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, beforeEach, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { parseYaml } from './yaml.mjs';

const repo = (path) => fileURLToPath(new URL(`../${path}`, import.meta.url));
const root = mkdtempSync(join(tmpdir(), 'shell-scripts-'));
after(() => rmSync(root, { recursive: true, force: true }));

let dir;
beforeEach(() => {
  dir = mkdtempSync(join(root, 'case-'));
  mkdirSync(join(dir, 'bin'));
});

/** Puts a stand-in for a command on the PATH of `run`. */
function command(name, script) {
  writeFileSync(join(dir, 'bin', name), `#!/usr/bin/env bash\n${script}\n`);
  chmodSync(join(dir, 'bin', name), 0o755);
}

function run(script, args, options = {}) {
  return spawnSync('bash', [repo(script), ...args], {
    encoding: 'utf8',
    ...options,
    env: { ...process.env, PATH: `${join(dir, 'bin')}:${process.env.PATH}`, CASE: dir, ...options.env },
  });
}

/** apt-get, answering each of its commands with the status named for it. */
function apt({ update, install }) {
  command('sudo', 'exec "$@"');
  command('dpkg', 'true');
  command(
    'apt-get',
    `while [ "$1" = -o ]; do shift 2; done
     echo "$*" >> "$CASE/calls"
     case "$1" in update) exit ${update} ;; install) exit ${install} ;; esac`,
  );
  const ran = run('scripts/apt.sh', ['cmake', 'nasm']);
  return { ...ran, calls: readFileSync(join(dir, 'calls'), 'utf8').trim().split('\n') };
}

test('a package list that cannot be read does not stop an install', () => {
  const ran = apt({ update: 100, install: 0 });
  assert.equal(ran.status, 0, ran.stderr);
  assert.deepEqual(ran.calls, [
    ...Array(3).fill('update --quiet'),
    'install --yes --no-install-recommends cmake nasm',
  ]);
  assert.match(ran.stderr, /::warning::some package lists could not be read/);
});

test('packages that cannot be installed fail after three tries', () => {
  const ran = apt({ update: 0, install: 100 });
  assert.notEqual(ran.status, 0);
  assert.equal(ran.calls.filter((call) => call.startsWith('install')).length, 3);
});

/** The release's comparison, of these layers on the runner and that answer of the registry. */
function layers(local, image) {
  command(
    'docker',
    `case "$1 $2" in
       "image inspect") echo '${JSON.stringify(local)}' ;;
       "buildx imagetools") echo '${JSON.stringify(image)}' ;;
       *) echo "unexpected: docker $*" >&2; exit 9 ;;
     esac`,
  );
  return run('scripts/check-pushed-layers.sh', ['ghcr.io/x/kage@sha256:00', 'kage:scanned']);
}
const [A, B] = ['sha256:aa', 'sha256:bb'];

test('a pushed image passes only with the very layers that were scanned', () => {
  const same = layers([A, B], { rootfs: { type: 'layers', diff_ids: [A, B] } });
  assert.equal(same.status, 0, same.stderr);
  for (const other of [[A], [B, A], [A, B, B]]) {
    const ran = layers([A, B], { rootfs: { diff_ids: other } });
    assert.equal(ran.status, 1);
    assert.match(ran.stdout, /::error::.* has other layers/);
  }
});

test('an answer without layers never passes, on either side', () => {
  for (const [local, image] of [
    [null, { rootfs: { diff_ids: null } }],
    [[], { rootfs: { diff_ids: [] } }],
    [[A], {}],
    [[A], { 'linux/amd64': { rootfs: { diff_ids: [A] } } }],
    [[A], null],
  ]) {
    assert.notEqual(layers(local, image).status, 0, JSON.stringify([local, image]));
  }
});

const [SIGNED, BEFORE] = ['a', 'b'].map((letter) => `sha256:${letter.repeat(64)}`);
const names = (digest) => `echo '"${digest}"'`;
const NOT_FOUND = 'echo "ERROR: ghcr.io/x/kage:3.0.3: not found" >&2; exit 1';

/** A registry that gives these answers one after the other, the last one for good. */
function registry(...answers) {
  rmSync(join(dir, 'looks'), { force: true });
  rmSync(join(dir, 'pauses'), { force: true });
  command('sleep', 'echo "$1" >> "$CASE/pauses"');
  command(
    'docker',
    `cat > /dev/null
     if [ "$1 $2 $3" != "buildx imagetools inspect" ]; then exit 0; fi
     echo "$4" >> "$CASE/looks"
     case "$(wc -l < "$CASE/looks" | tr -d ' ')" in
       ${answers.map((answer, at) => `${at + 1 < answers.length ? at + 1 : '*'}) ${answer} ;;`).join('\n')}
     esac`,
  );
}
const lines = (name) => {
  const path = join(dir, name);
  return existsSync(path) ? readFileSync(path, 'utf8').trim().split('\n') : [];
};
const tagDigest = () => run('scripts/check-tag-digest.sh', ['ghcr.io/x/kage:3.0.3', SIGNED]);

test('a tag that names the signed digest passes at the first look', () => {
  registry(names(SIGNED));
  const ran = tagDigest();
  assert.equal(ran.status, 0, ran.stderr);
  assert.equal(lines('looks').length, 1);
  assert.deepEqual(lines('pauses'), []);
});

test('a tag the registry shows late, or as it was before, is asked for again', () => {
  for (const late of [NOT_FOUND, names(BEFORE), 'true']) {
    registry(late, late, names(SIGNED));
    const ran = tagDigest();
    assert.equal(ran.status, 0, ran.stdout);
    assert.equal(lines('looks').length, 3);
    assert.doesNotMatch(ran.stdout, /::error::/);
  }
});

test('a tag that never names the signed digest fails after a minute, with what was seen last', () => {
  for (const [last, said] of [
    [NOT_FOUND, /3\.0\.3: not found/],
    [names(BEFORE), new RegExp(`it names "${BEFORE}"`)],
    ['true', /it names nothing/],
    // The digest beside a failure, or inside another answer, is not the tag's.
    [`${names(SIGNED)}; exit 1`, /no answer/],
    [`echo '["${SIGNED}"]'`, /it names \["sha256/],
  ]) {
    registry(names(BEFORE), last);
    const ran = tagDigest();
    assert.equal(ran.status, 1, last);
    assert.match(ran.stdout, /^::error::.*/m);
    assert.match(ran.stdout, said);
    const waited = lines('pauses').reduce((sum, pause) => sum + Number(pause), 0);
    assert.equal(waited, 60);
  }
});

test('what is no digest is held against no tag', () => {
  registry('true');
  for (const digest of ['sha256:', 'sha256:aa', 'latest', SIGNED.toUpperCase()]) {
    const ran = run('scripts/check-tag-digest.sh', ['ghcr.io/x/kage:3.0.3', digest]);
    assert.equal(ran.status, 1, digest);
  }
  assert.deepEqual(lines('looks'), []);
});

test('the release holds every tag against the digest it signed', () => {
  const { tags } = parseYaml(readFileSync(repo('.github/workflows/release.yaml'), 'utf8')).jobs;
  const step = tags.steps.at(-1);
  const image = 'ghcr.io/x/kage';
  mkdirSync(join(dir, 'release'));
  writeFileSync(join(dir, 'release', 'kage.digest'), `${image}@${SIGNED}\n`);
  symlinkSync(repo('scripts'), join(dir, 'scripts'));
  const moved = ['3.0.3', '3.0', 'latest'].map((tag) => `${image}:${tag}`);
  const release = () =>
    spawnSync('bash', ['-e', '-c', step.run], {
      cwd: dir,
      encoding: 'utf8',
      env: {
        ...process.env,
        ...{ PATH: `${join(dir, 'bin')}:${process.env.PATH}`, CASE: dir },
        ...{ IMAGE: image, NAME: 'kage', TAGS: moved.join('\n') },
        GITHUB_STEP_SUMMARY: join(dir, 'summary'),
      },
    });
  // As 3.0.3 was: the first tag is not there yet; and `latest` is the old one.
  registry(NOT_FOUND, names(SIGNED), names(SIGNED), names(BEFORE), names(SIGNED));
  const ran = release();
  assert.equal(ran.status, 0, ran.stdout);
  assert.deepEqual([...new Set(lines('looks'))], moved);
  assert.equal(lines('summary').filter((line) => line.includes(SIGNED)).length, 3);
  // One tag that stays wrong is enough, the last one too.
  registry(names(SIGNED), names(SIGNED), names(BEFORE));
  assert.equal(release().status, 1);
});

test("the QA harness's add-domains ends well after a reload that worked", () => {
  // An answer far larger than a pipe holds: whoever stops reading after its
  // first line breaks the pipe every time.
  command(
    'curl',
    `while [ "$#" -gt 0 ]; do
       case "$1" in --dump-header) echo 'x: y' > "$2" ;; --output) head -c 4000000 /dev/zero | tr '\\0' x > "$2" ;; esac
       shift
     done
     printf 200`,
  );
  const stack = join(dir, 'runs', 'one');
  mkdirSync(join(stack, 'policies'), { recursive: true });
  writeFileSync(join(stack, 'env.sh'), 'export KAGE_PUBLISH_PORT=1\n');
  writeFileSync(join(stack, 'admin.token'), 'not-a-token\n');
  writeFileSync(join(stack, 'policies', 'domains.yaml'), 'domains: {}\n');
  const ran = run('tests/qa/stack.sh', ['add-domains', 'one'], {
    input: '  example.org:\n    pacing: fast\n',
    env: { QA_RUNS: join(dir, 'runs') },
  });
  assert.equal(ran.status, 0, ran.stderr);
  assert.equal(ran.stdout, 'HTTP 200\n');
  assert.equal(
    readFileSync(join(stack, 'policies', 'domains.yaml'), 'utf8'),
    'domains:\n  example.org:\n    pacing: fast\n',
  );
});
