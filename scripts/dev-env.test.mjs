// scripts/dev-env.sh gives the `kage` of `just dev` what deploy/.env says.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { parseYaml } from './yaml.mjs';

const script = fileURLToPath(new URL('dev-env.sh', import.meta.url));

/**
 * The variables that sourcing the script with this `.env` exports to kage.
 * The folder the script was tried in is written as `<root>`.
 */
function sourced(env, shell = {}) {
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'dev-env-')));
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
        .replaceAll(root, '<root>')
        .split('\n')
        .filter((line) => /^(?:KAGE__|RUST_LOG=)/.test(line))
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

test('every setting compose gives kage from the file reaches the kage of `just dev`', () => {
  const compose = readFileSync(new URL('../deploy/compose.yaml', import.meta.url), 'utf8');
  const { environment } = parseYaml(compose, { merge: true }).services.kage;
  /** kage's name of each setting that hangs on a variable, and the variable's. */
  const settings = Object.entries(environment).flatMap(([key, value]) => {
    const variable = /\$\{(\w+)/.exec(String(value))?.[1];
    return variable === undefined ? [] : [[key, variable]];
  });
  const names = settings.map(([, variable]) => variable);
  // The anchor with the secrets is read too, and so are the other settings.
  for (const name of ['KAGE_MASTER_KEY', 'KAGE_EGRESS_MODE']) assert.ok(names.includes(name), name);
  // Each has a value of its own, a path where a path belongs.
  const kage = sourced(names.map((name) => `${name}=/of-${name}/\n`).join(''));
  const forgotten = settings.filter(([key, name]) => !kage[key]?.includes(`/of-${name}/`));
  assert.deepEqual(forgotten, [], 'scripts/dev-env.sh does not hand these on');
});

test('a list is named from deploy/, as compose reads its path', () => {
  const { KAGE__PROXIES__STATIC_LIST_FILE: list, KAGE__LIST_URL__SOURCES_FILE: sources } = sourced(
    `${SECRETS}KAGE_STATIC_LIST_FILE=./proxies.txt\nKAGE_LIST_SOURCES_FILE=secrets/sources.yaml\n`,
  );
  assert.equal(list, '<root>/deploy/proxies.txt');
  assert.equal(sources, '<root>/deploy/secrets/sources.yaml');
  const kage = sourced(`${SECRETS}KAGE_STATIC_LIST_FILE=\n`);
  assert.ok(!('KAGE__PROXIES__STATIC_LIST_FILE' in kage));
  assert.ok(!('KAGE__EGRESS__MODE' in kage));
});
