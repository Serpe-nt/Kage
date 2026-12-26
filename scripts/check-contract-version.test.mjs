// What check-contract-version.mjs takes for a contract that moved without its
// version (spec §10.2), tried on repositories made for it.
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const script = fileURLToPath(new URL('check-contract-version.mjs', import.meta.url));
const root = mkdtempSync(join(tmpdir(), 'kage-contract-version-'));
after(() => rmSync(root, { recursive: true, force: true }));

const DOCUMENT = 'sidecar/packages/contract/openapi.json';
const origin = join(root, 'origin.git');
const work = join(root, 'work');
const git = (cwd, ...parameters) =>
  execFileSync('git', parameters, {
    cwd,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'ignore'],
  }).trim();
const write = (cwd, version, says) => {
  const file = join(cwd, DOCUMENT);
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, JSON.stringify({ info: { version }, says }));
};
const release = (tag) => {
  git(work, 'add', '--all');
  git(
    work,
    ...['-c', 'user.name=t', '-c', 'user.email=t@example.org', '-c', 'commit.gpgsign=false'],
    ...['commit', '--quiet', '--allow-empty', '--message', tag],
  );
  git(work, 'tag', tag);
  git(work, 'push', '--quiet', 'origin', 'main', tag);
};
const check = (cwd, ...parameters) => {
  const { status, stdout, stderr } = spawnSync(process.execPath, [script, ...parameters], {
    cwd,
    encoding: 'utf8',
  });
  return { ok: status === 0, stdout, stderr };
};

git(root, 'init', '--quiet', '--bare', '--initial-branch=main', origin);
git(root, 'init', '--quiet', '--initial-branch=main', work);
git(work, 'remote', 'add', 'origin', origin);
release('v0.9.0');
write(work, '1.0.0', 'first');
release('v1.0.0');
write(work, '1.1.0', 'second');
release('v1.1.0');
// No release: what it says binds nobody.
write(work, '1.2.0', 'a candidate');
release('v1.2.0-rc.1');

test('the contract of a release may stay, and may change with its version', () => {
  write(work, '1.1.0', 'second');
  const same = check(work);
  assert.equal(same.ok, true, same.stderr);
  assert.match(same.stdout, /none of 2 releases/);
  write(work, '1.2.0', 'third');
  assert.equal(check(work).ok, true);
});

test('a change that keeps the version is refused, and one that takes an older one', () => {
  write(work, '1.1.0', 'third');
  const kept = check(work);
  assert.equal(kept.ok, false);
  assert.match(kept.stderr, /not the one of v1\.1\.0, and its version is still 1\.1\.0/);
  assert.match(kept.stderr, /CONTRACT_SEMVER/);
  write(work, '1.0.0', 'third');
  assert.match(check(work).stderr, /not the one of v1\.0\.0,/);
});

test("CI's checkout, one commit and no tag, learns the releases", () => {
  const checkout = join(root, 'checkout');
  const url = pathToFileURL(origin).href;
  git(root, 'clone', '--quiet', '--depth=1', '--no-tags', url, checkout);
  assert.equal(git(checkout, 'tag', '--list'), '');
  write(checkout, '1.1.0', 'third');
  assert.match(check(checkout).stderr, /not the one of v1\.1\.0,/);
  write(checkout, '1.1.0', 'second');
  assert.equal(check(checkout).ok, true);
});

test('a full clone keeps its history', () => {
  const clone = join(root, 'clone');
  git(root, 'clone', '--quiet', '--no-tags', pathToFileURL(origin).href, clone);
  const before = git(clone, 'rev-list', '--count', 'HEAD');
  assert.equal(check(clone).ok, true);
  assert.equal(git(clone, 'rev-parse', '--is-shallow-repository'), 'false');
  assert.equal(git(clone, 'rev-list', '--count', 'HEAD'), before);
});

test('a remote that does not answer is no yes', () => {
  write(work, '1.1.0', 'second');
  const { ok, stderr } = check(work, join(root, 'nowhere'));
  assert.equal(ok, false);
  assert.match(stderr, /cannot read the releases/);
});

test('`just contract-check` asks it', () => {
  const justfile = readFileSync(new URL('../justfile', import.meta.url), 'utf8');
  const recipe = /^contract-check:\n((?: {4}.*\n)+)/m.exec(justfile.replaceAll('\r\n', '\n'))[1];
  assert.match(recipe, /^ {4}node scripts\/check-contract-version\.mjs$/m);
});
