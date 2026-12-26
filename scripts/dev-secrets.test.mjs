// Tests of scripts/dev-secrets.sh: what an operator wrote is kept, whatever
// the file's last byte, a key without a value gets one, and a second run
// changes nothing (F137, cli-05, F679).

import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const script = join(dirname(fileURLToPath(import.meta.url)), 'dev-secrets.sh');

/** Runs the script in a copy of the layout it expects, on this `.env`. */
function run(env) {
  const root = mkdtempSync(join(tmpdir(), 'dev-secrets-'));
  try {
    mkdirSync(join(root, 'scripts'));
    mkdirSync(join(root, 'deploy'));
    copyFileSync(script, join(root, 'scripts', 'dev-secrets.sh'));
    const file = join(root, 'deploy', '.env');
    if (env !== undefined) {
      writeFileSync(file, env);
    }
    execFileSync('bash', [join(root, 'scripts', 'dev-secrets.sh')], { stdio: 'pipe' });
    const first = readFileSync(file, 'utf8');
    execFileSync('bash', [join(root, 'scripts', 'dev-secrets.sh')], { stdio: 'pipe' });
    const second = readFileSync(file, 'utf8');
    return { first, second };
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

const keys = (text) =>
  text
    .split('\n')
    .filter((line) => line.length > 0)
    .map((line) => line.split('=')[0]);

test('a last line without its newline keeps its value and the new keys come on lines of their own', () => {
  const { first, second } = run('KAGE_EGRESS_MODE=direct');
  const lines = first.split('\n');
  assert.equal(lines[0], 'KAGE_EGRESS_MODE=direct');
  assert.deepEqual(keys(first), [
    'KAGE_EGRESS_MODE',
    'KAGE_POSTGRES_PASSWORD',
    'KAGE_SIDECAR_TOKEN',
    'KAGE_MASTER_KEY',
    'KAGE_GRAFANA_ADMIN_PASSWORD',
  ]);
  assert.ok(first.endsWith('\n'));
  // Run again: nothing to add, nothing changed.
  assert.equal(second, first);
});

test('a complete file is left as it is and a missing file is made', () => {
  const made = run(undefined).first;
  assert.equal(keys(made).length, 4);
  const { first } = run(made);
  assert.equal(first, made);
  // An empty file gets no blank line in front.
  assert.ok(!run('').first.startsWith('\n'));
});

test('a key without a value gets one where it stands, and a value beside it is kept', () => {
  const written = [
    'KAGE_POSTGRES_PASSWORD=mine',
    'KAGE_SIDECAR_TOKEN=',
    '# a line of the operator, kept',
    'KAGE_MASTER_KEY= ',
  ];
  const { first, second } = run(`${written.join('\n')}\n`);
  const lines = first.split('\n');
  assert.equal(lines[0], written[0]);
  assert.match(lines[1], /^KAGE_SIDECAR_TOKEN=[0-9a-f]{64}$/);
  assert.equal(lines[2], written[2]);
  assert.match(lines[3], /^KAGE_MASTER_KEY=[0-9a-f]{64}$/);
  assert.match(lines[4], /^KAGE_GRAFANA_ADMIN_PASSWORD=[0-9a-f]{32}$/);
  assert.equal(lines.length, 6);
  assert.equal(second, first);
});

test('a copy of the example file is filled, and keeps its other lines', () => {
  const example = readFileSync(join(dirname(script), '..', 'deploy', '.env.example'), 'utf8');
  const { first } = run(example);
  const secret = /^(KAGE_[A-Z_]+)=[0-9a-f]+$/;
  const kept = (text) => text.split('\n').filter((line) => line.startsWith('#'));
  assert.deepEqual(kept(first), kept(example));
  const drawn = first.split('\n').filter((line) => secret.test(line));
  assert.deepEqual(keys(drawn.join('\n')).sort(), [
    'KAGE_GRAFANA_ADMIN_PASSWORD',
    'KAGE_MASTER_KEY',
    'KAGE_POSTGRES_PASSWORD',
    'KAGE_SIDECAR_TOKEN',
  ]);
});
