// scripts/dev-env.sh gives the `kage` of `just dev` what deploy/.env says.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { copyFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const script = fileURLToPath(new URL('dev-env.sh', import.meta.url));

/** The variables that sourcing the script with this `.env` exports to kage. */
function sourced(env, shell = {}) {
  const root = mkdtempSync(join(tmpdir(), 'dev-env-'));
  try {
    mkdirSync(join(root, 'scripts'));
    mkdirSync(join(root, 'deploy'));
    copyFileSync(script, join(root, 'scripts', 'dev-env.sh'));
    writeFileSync(join(root, 'deploy', '.env'), env);
    // As the justfile's recipes run it: errors and unset variables end it.
    const { status, stdout, stderr } = spawnSync(
      'bash',
      ['-euo', 'pipefail', '-c', 'source scripts/dev-env.sh && env'],
      { cwd: root, encoding: 'utf8', env: { PATH: process.env.PATH, ...shell } },
    );
    assert.equal(status, 0, stderr);
    return Object.fromEntries(
      stdout
        .split('\n')
        .filter((line) => line.startsWith('KAGE__'))
        .map((line) => [line.slice(0, line.indexOf('=')), line.slice(line.indexOf('=') + 1)]),
    );
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

const SECRETS = 'KAGE_POSTGRES_PASSWORD=p\nKAGE_SIDECAR_TOKEN=t\nKAGE_MASTER_KEY=k\n';
const GENERATOR = 'KAGE__ENGINES__FIREFOX__GENERATOR';

test('the generator of Firefox personas reaches kage as it reaches the sidecar', () => {
  const kage = sourced(`${SECRETS}KAGE_FIREFOX_GENERATOR=camoufox\n`);
  assert.equal(kage[GENERATOR], 'camoufox');
  assert.equal(kage.KAGE__SIDECAR__TOKEN, 't');
});

test('a file that does not name one leaves it to kage and to the shell', () => {
  assert.ok(!(GENERATOR in sourced(SECRETS)));
  assert.ok(!(GENERATOR in sourced(`${SECRETS}KAGE_FIREFOX_GENERATOR=\n`)));
  assert.equal(sourced(SECRETS, { [GENERATOR]: 'camoufox' })[GENERATOR], 'camoufox');
});
