#!/usr/bin/env node
// Fails when a release has the sidecar contract's version of this checkout and
// another contract (spec §10.2). Kage takes a sidecar for its own by that
// version alone: with a change that kept it, a sidecar of the release would
// pass for one of the new Kage.
//
//   node scripts/check-contract-version.mjs [remote]
//
// Every change counts, one of a description too: it says what a field means.
// Between two releases one move is enough. It asks the remote (`origin`) for
// the version tags, since CI's checkout has none; a remote that does not
// answer is an error, never a yes.
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { isDeepStrictEqual } from 'node:util';

const DOCUMENT = 'sidecar/packages/contract/openapi.json';

const git = (...parameters) =>
  execFileSync('git', parameters, {
    encoding: 'utf8',
    maxBuffer: 64 * 1024 * 1024,
    stdio: ['ignore', 'pipe', 'inherit'],
  });

const remote = process.argv[2] ?? 'origin';
// A full clone stays one: `--depth` would cut its history.
const shallow = git('rev-parse', '--is-shallow-repository').trim() === 'true';
try {
  git(
    'fetch',
    '--quiet',
    '--no-tags',
    ...(shallow ? ['--depth=1'] : []),
    remote,
    'refs/tags/v*:refs/tags/v*',
  );
} catch {
  console.error(`cannot read the releases of ${remote}: whether the contract moved is not known`);
  process.exit(1);
}

const own = JSON.parse(readFileSync(DOCUMENT, 'utf8'));
const version = own.info.version;
const releases = git('tag', '--list', 'v*')
  .split('\n')
  .filter((tag) => /^v\d+\.\d+\.\d+$/.test(tag))
  // A release from before the contract has no document.
  .filter((tag) => git('ls-tree', '--name-only', tag, '--', DOCUMENT) !== '');
const changed = releases.filter((tag) => {
  const released = JSON.parse(git('show', `${tag}:${DOCUMENT}`));
  return released.info.version === version && !isDeepStrictEqual(released, own);
});

if (changed.length > 0) {
  console.error(
    `the sidecar contract is not the one of ${changed.join(', ')}, and its version is still ${version}.\n` +
      'Move CONTRACT_SEMVER (sidecar/packages/contract/src/common.ts), run `just openapi` and commit the result.',
  );
  process.exit(1);
}
console.log(`contract ${version}: none of ${releases.length} releases has another one of that version`);
