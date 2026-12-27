// What check-release-tag.sh lets a release begin from (ADR 0025), tried on
// repositories made for it, and what release.yaml does with its answer.
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { parseYaml } from './yaml.mjs';

const script = fileURLToPath(new URL('check-release-tag.sh', import.meta.url));
const root = mkdtempSync(join(tmpdir(), 'kage-release-tag-'));
after(() => rmSync(root, { recursive: true, force: true }));

const origin = join(root, 'origin.git');
const work = join(root, 'work');
const git = (cwd, ...parameters) =>
  execFileSync('git', parameters, {
    cwd,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'ignore'],
  }).trim();
const commit = (name) => {
  git(
    work,
    ...['-c', 'user.name=t', '-c', 'user.email=t@example.org', '-c', 'commit.gpgsign=false'],
    ...['commit', '--quiet', '--allow-empty', '--message', name],
  );
  return git(work, 'rev-parse', 'HEAD');
};
const check = (tag, sha) => {
  const { status, stdout, stderr } = spawnSync('bash', [script, tag, sha], {
    cwd: work,
    encoding: 'utf8',
  });
  return { ok: status === 0, stdout: stdout.trim(), stderr };
};

git(root, 'init', '--quiet', '--bare', '--initial-branch=main', origin);
git(root, 'init', '--quiet', '--initial-branch=main', work);
git(work, 'remote', 'add', 'origin', origin);
const released = commit('2.2.0');
git(work, 'tag', 'v2.2.0');
const onMain = commit('main goes on');
git(work, 'push', '--quiet', 'origin', 'main', 'v2.2.0');
git(work, 'checkout', '--quiet', '-b', 'release/2.2', released);
const fix = commit('a fix of 2.2');
git(work, 'tag', 'v2.2.1');
git(work, 'push', '--quiet', 'origin', 'release/2.2', 'v2.2.1');
git(work, 'checkout', '--quiet', '-b', 'claude/nowhere', released);
const elsewhere = commit('on a branch of its own');
git(work, 'push', '--quiet', 'origin', 'claude/nowhere');

test('a tag on main, or on the branch of its own version, may be released', () => {
  assert.deepEqual(check('v2.2.1', fix), {
    ok: true,
    stdout: 'latest=true\nminor=true',
    stderr: '',
  });
  assert.equal(check('v2.3.0', onMain).ok, true);
});

test('a tag anywhere else is refused, and nothing is printed for the job', () => {
  for (const [tag, sha] of [
    ['v2.2.2', elsewhere],
    // The branch of another version is no branch of this one.
    ['v2.3.0', fix],
    ['v2.1.1', fix],
    ['v22.1.0', fix],
    ['v2.2.1-rc.1', fix],
    ['2.2.1', fix],
    ['v2.2.1', '0'.repeat(40)],
  ]) {
    const { ok, stdout, stderr } = check(tag, sha);
    assert.equal(ok, false, tag);
    assert.equal(stdout, '', tag);
    assert.match(stderr, /::error::/, tag);
  }
});

test('a fix of an older version leaves `latest` where it is', () => {
  // By the numbers, not by their letters: 2.10 is after 2.2.
  git(work, 'tag', 'v2.10.0', onMain);
  git(work, 'push', '--quiet', 'origin', 'v2.10.0');
  assert.equal(check('v2.2.1', fix).stdout, 'latest=false\nminor=true');
  assert.equal(check('v2.10.0', onMain).stdout, 'latest=true\nminor=true');
});

test('a release that is run again after a newer one takes no tag back', () => {
  assert.equal(check('v2.10.0', onMain).stdout, 'latest=true\nminor=true');
  // v2.1.0 and v2.100.0 are of another X.Y than 2.10.
  for (const tag of ['v2.1.0', 'v2.10.1']) {
    git(work, 'tag', tag, onMain);
    git(work, 'push', '--quiet', 'origin', tag);
  }
  assert.equal(check('v2.10.0', onMain).stdout, 'latest=false\nminor=false');
  assert.equal(check('v2.10.1', onMain).stdout, 'latest=true\nminor=true');
  git(work, 'tag', 'v2.100.0', onMain);
  git(work, 'push', '--quiet', 'origin', 'v2.100.0');
  assert.equal(check('v2.10.1', onMain).stdout, 'latest=false\nminor=true');
  assert.equal(check('v2.1.0', onMain).stdout, 'latest=false\nminor=true');
});

test('a tag without a dated section in the changelog is refused before anything is built', () => {
  const text = readFileSync(new URL('../.github/workflows/release.yaml', import.meta.url), 'utf8');
  const { jobs } = parseYaml(text);
  // Every other job waits for `verify`, by itself or through another.
  for (const [name, { needs }] of Object.entries(jobs)) {
    if (name !== 'verify') assert.ok([needs].flat().includes('verify'), name);
  }
  const { run } = jobs.verify.steps.find(({ name }) => /changelog/.test(name));
  const folder = mkdtempSync(join(root, 'changelog-'));
  const passes = (changelog, tag = 'v3.0.1') => {
    writeFileSync(join(folder, 'CHANGELOG.md'), changelog);
    const { status, stdout } = spawnSync('bash', ['-e', '-c', run], {
      cwd: folder,
      encoding: 'utf8',
      env: { ...process.env, GITHUB_REF_NAME: tag },
    });
    assert.equal(/::error::/.test(stdout), status !== 0);
    return status === 0;
  };
  assert.ok(passes('# Changelog\n\n## [Unreleased]\n\n## [3.0.1] - 2026-12-28\n\n- x\n'));
  for (const changelog of [
    '## [Unreleased]\n\n## [3.0.0] - 2026-12-27\n',
    '## [3.0.1]\n',
    '## [3.0.1] - Unreleased\n',
    '## [3.0.10] - 2026-12-28\n',
    '## [3x0.1] - 2026-12-28\n',
    '### [3.0.1] - 2026-12-28\n',
    'See "## [3.0.1] - 2026-12-28".\n',
    '',
  ]) {
    assert.ok(!passes(changelog), changelog);
  }
  // The released ones would have passed.
  const changelog = readFileSync(new URL('../CHANGELOG.md', import.meta.url), 'utf8');
  for (const tag of ['v3.0.0', 'v2.2.1', 'v1.0.0']) assert.ok(passes(changelog, tag), tag);
});

test('the release asks the script first, and again in each job that moves a tag', () => {
  const text = readFileSync(new URL('../.github/workflows/release.yaml', import.meta.url), 'utf8');
  const { verify, images, tags, publish } = parseYaml(text).jobs;
  const asks = 'scripts/check-release-tag.sh "${GITHUB_REF_NAME}" "${GITHUB_SHA}"';
  assert.ok(verify.steps.some(({ run }) => run === asks));
  assert.equal(images.needs, 'verify');
  // "Re-run failed jobs" keeps the outputs of the jobs that passed.
  assert.doesNotMatch(text, /needs\.\w+\.outputs\.(?:latest|minor)/);
  for (const [job, uses] of [
    [tags, tags.steps.findIndex(({ id }) => id === 'meta')],
    [publish, publish.steps.length - 1],
  ]) {
    const at = job.steps.findIndex(({ id }) => id === 'line');
    assert.equal(job.steps[at].run, `${asks} >> "$GITHUB_OUTPUT"`);
    assert.ok(at < uses);
    // The script needs the history, and a checkout empties the folder.
    assert.match(job.steps[0].uses, /^actions\/checkout@/);
    assert.equal(job.steps[0].with['fetch-depth'], 0);
  }
  const meta = tags.steps.find(({ id }) => id === 'meta');
  assert.equal(meta.with.flavor, 'latest=${{ steps.line.outputs.latest }}');
  assert.deepEqual(meta.with.tags.trim().split('\n'), [
    'type=semver,pattern={{version}}',
    'type=semver,pattern={{major}}.{{minor}},enable=${{ steps.line.outputs.minor }}',
  ]);
  const creates = publish.steps.at(-1);
  assert.equal(creates.env.LATEST, '${{ steps.line.outputs.latest }}');
  assert.match(creates.run, /gh release create[^]* --latest="\$\{LATEST\}"/);
});
