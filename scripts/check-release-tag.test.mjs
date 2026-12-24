// What check-release-tag.sh lets a release begin from (ADR 0025), tried on
// repositories made for it, and what release.yaml does with its answer.
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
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
    stdout: 'latest=true',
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
  assert.equal(check('v2.2.1', fix).stdout, 'latest=false');
  assert.equal(check('v2.10.0', onMain).stdout, 'latest=true');
});

test('the release asks the script first, and moves `latest` only as it says', () => {
  const text = readFileSync(new URL('../.github/workflows/release.yaml', import.meta.url), 'utf8');
  const { verify, images, tags, publish } = parseYaml(text).jobs;
  const asks = verify.steps.find(({ id }) => id === 'line');
  assert.equal(
    asks.run,
    'scripts/check-release-tag.sh "${GITHUB_REF_NAME}" "${GITHUB_SHA}" >> "$GITHUB_OUTPUT"',
  );
  assert.equal(verify.outputs.latest, '${{ steps.line.outputs.latest }}');
  assert.equal(images.needs, 'verify');
  const meta = tags.steps.find(({ id }) => id === 'meta');
  assert.equal(meta.with.flavor, 'latest=${{ needs.verify.outputs.latest }}');
  const creates = publish.steps.at(-1);
  assert.equal(creates.env.LATEST, '${{ needs.verify.outputs.latest }}');
  assert.match(creates.run, /gh release create[^]* --latest="\$\{LATEST\}"/);
});
