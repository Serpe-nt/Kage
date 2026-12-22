// Tests of scripts/patch-camoufox-juggler.mjs on an archive made here (F282,
// ADR 0021): what it changes keeps its length and its place, and anything
// but the archive it was told of is refused and left alone.

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  chmodSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { crc32 } from 'node:zlib';

const tool = join(dirname(fileURLToPath(import.meta.url)), 'patch-camoufox-juggler.mjs');
const sha256 = (buffer) => createHash('sha256').update(buffer).digest('hex');

const MAIN = 'modules/juggler/content/main.js';
const REGISTRY = 'modules/juggler/TargetRegistry.js';
const ENTRIES = {
  [MAIN]:
    'start();\ndocShell.overrideHasFocus = true;\ndocShell.forceActiveState = true;\nend();\n',
  [REGISTRY]: `class PageTarget {
    // Serialize all tab-switching commands per tabbed browser
    // to disallow concurrent tab switching.
    const result = globalTabAndWindowActivationChain.then(async () => {
      this._window.focus();
      select();
`,
  'other.js': 'untouched();\n',
};

/** A zip archive that stores its entries uncompressed, as `omni.ja` does. */
function archiveOf(entries) {
  const locals = [];
  const central = [];
  let offset = 0;
  for (const [name, text] of Object.entries(entries)) {
    const data = Buffer.from(text, 'latin1');
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt32LE(crc32(data), 14);
    local.writeUInt32LE(data.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(name.length, 26);
    const record = Buffer.alloc(46);
    record.writeUInt32LE(0x02014b50, 0);
    record.writeUInt32LE(crc32(data), 16);
    record.writeUInt32LE(data.length, 20);
    record.writeUInt32LE(data.length, 24);
    record.writeUInt16LE(name.length, 28);
    record.writeUInt32LE(offset, 42);
    locals.push(local, Buffer.from(name), data);
    central.push(record, Buffer.from(name));
    offset += 30 + name.length + data.length;
  }
  const directory = Buffer.concat(central);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(Object.keys(entries).length, 10);
  end.writeUInt32LE(directory.length, 12);
  end.writeUInt32LE(offset, 16);
  return Buffer.concat([...locals, directory, end]);
}

/** Runs `act` with a directory that holds this archive as `omni.ja`. */
function withArchive(archive, act) {
  const root = mkdtempSync(join(tmpdir(), 'kage-juggler-'));
  try {
    const file = join(root, 'omni.ja');
    writeFileSync(file, archive);
    chmodSync(file, 0o644);
    act({
      file,
      run: (...args) => spawnSync(process.execPath, [tool, root, ...args], { encoding: 'utf8' }),
      left: () => readdirSync(root),
    });
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

/** The checksum the change gives, which the tool names where the pin says another. */
const resultOf = (run, from) =>
  /the change gave ([0-9a-f]{64})/.exec(run('--from', from, '--to', '0'.repeat(64)).stderr)?.[1];

test('changes the three statements, keeps every length and writes both checksums', () => {
  const before = archiveOf(ENTRIES);
  withArchive(before, ({ file, run, left }) => {
    const from = sha256(before);
    const to = resultOf(run, from);
    // What the pin did not say was not written.
    assert.deepEqual(readFileSync(file), before);
    const applied = run('--from', from, '--to', to);
    assert.equal(applied.status, 0, applied.stderr);
    const after = readFileSync(file);
    assert.equal(sha256(after), to);
    assert.equal(after.length, before.length);

    // An archive made anew of the changed texts is the same, checksums and all.
    const main = ENTRIES[MAIN]
      .replace('docShell.overrideHasFocus = true;', 'void 0; /* Kage: real focus    */')
      .replace('docShell.forceActiveState = true;', 'void 0; /* Kage: real activity */');
    const note = 'One tab switch at a time. Kage: and the page has the focus.';
    const registry = ENTRIES[REGISTRY].replace(
      /    \/\/ Serialize[^]*?focus\(\);\n/,
      (found) => {
        const rest = `    const result = globalTabAndWindowActivationChain.then(async () => {
      this._window.focus();
      this._linkedBrowser.focus();
`;
        return `    // ${note.padEnd(found.length - rest.length - 8)}\n${rest}`;
      },
    );
    assert.deepEqual(after, archiveOf({ ...ENTRIES, [MAIN]: main, [REGISTRY]: registry }));

    assert.equal(statSync(file).mode & 0o777, 0o644);
    assert.deepEqual(left(), ['omni.ja']);
    // A second run changes nothing and says so.
    const again = run('--from', from, '--to', to);
    assert.equal(again.status, 0);
    assert.match(again.stdout, /already/);
    assert.equal(run('--to', to, '--check').status, 0);
    assert.deepEqual(readFileSync(file), after);
  });
});

test('refuses any other archive and leaves it alone', () => {
  const pinned = sha256(archiveOf(ENTRIES));
  const others = {
    'another build': archiveOf({ ...ENTRIES, 'other.js': 'another();\n' }),
    'no archive': Buffer.from('nothing'),
  };
  for (const [what, archive] of Object.entries(others)) {
    withArchive(archive, ({ file, run }) => {
      const refused = run('--from', pinned, '--to', '0'.repeat(64));
      assert.equal(refused.status, 1, what);
      assert.match(refused.stderr, /This tool changes the pinned build only/, what);
      assert.equal(run('--to', '0'.repeat(64), '--check').status, 1, what);
      assert.deepEqual(readFileSync(file), archive, what);
    });
  }
});

test('refuses a build whose driver no longer has the statements, whatever the pins say', () => {
  const archive = archiveOf({ ...ENTRIES, [MAIN]: 'docShell.overrideHasFocus = true;\n' });
  withArchive(archive, ({ file, run }) => {
    const refused = run('--from', sha256(archive), '--to', '0'.repeat(64));
    assert.equal(refused.status, 1);
    assert.match(refused.stderr, /expected 1 of "docShell.forceActiveState = true;"/);
    assert.deepEqual(readFileSync(file), archive);
  });
});
