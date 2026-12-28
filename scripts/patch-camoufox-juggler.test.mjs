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
import { runInNewContext } from 'node:vm';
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
    });
    const onOpenWindow = async (appWindow) => {
      // In persistent mode, window might be opened long ago and might be
      // already initialized.
      //
      // In this case, we want to keep this callback synchronous so that we will call
      // \`onTabOpenListener\` synchronously and before the sync IPc message \`juggler:content-ready\`.
      if (domWindow.document.readyState === 'uninitialized' || domWindow.document.readyState === 'loading') {
        // For non-initialized windows, DOMContentLoaded initializes gBrowser
        // and starts tab loading (see //browser/base/content/browser.js), so we
        // are guaranteed to call \`onTabOpenListener\` before the sync IPC message
        // \`juggler:content-ready\`.
        await helper.awaitEvent(domWindow, 'DOMContentLoaded');
      }

      // Firefox 150+: chrome window may report readyState=complete before
      // gBrowser is populated. Wait for it if missing.
      if (!domWindow.gBrowser) {
        await new Promise((resolve, reject) => {
          const start = Date.now();
          const tick = () => {
            if (domWindow.gBrowser) return resolve();
            if (Date.now() - start > 15000) return reject(new Error('gBrowser never populated'));
            domWindow.setTimeout(tick, 50);
          };
          tick();
        });
      }
      if (!domWindow.gBrowser)
        return;
      const tabContainer = domWindow.gBrowser.tabContainer;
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

/** One entry of such an archive, as text. */
function entryOf(archive, name) {
  const header = archive.indexOf(Buffer.from(name)) - 30;
  const start = header + 30 + name.length;
  return archive.toString('latin1', start, start + archive.readUInt32LE(header + 22));
}

/** What the text of the statements for each window begins and ends with. */
const WINDOW = /      \/\/ Kage \(ADR 0021\)[^]*?(?=      const tabContainer)/;

test('makes every change, keeps every length and writes both checksums', () => {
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
    const focus = ENTRIES[REGISTRY].replace(
      /    \/\/ Serialize[^]*?focus\(\);\n/,
      (found) => {
        const rest = `    const result = globalTabAndWindowActivationChain.then(async () => {
      this._window.focus();
      this._linkedBrowser.focus();
`;
        return `    // ${note.padEnd(found.length - rest.length - 8)}\n${rest}`;
      },
    );
    // The comments go, and the statements come where they made room.
    const added = WINDOW.exec(entryOf(after, REGISTRY))?.[0] ?? '';
    const [head, waits] = focus.split(/(?<=async \(appWindow\) => \{\n)/);
    const registry =
      head +
      waits
        .replace(/^ *\/\/.*\n/gm, '')
        .replace('      const tabContainer', (found) => added + found);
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

test('gives a browser window a file for the prints of its keys, and leaves it the whole screen', () => {
  const before = archiveOf(ENTRIES);
  withArchive(before, ({ file, run }) => {
    const from = sha256(before);
    assert.equal(run('--from', from, '--to', resultOf(run, from)).status, 0);
    const statements = WINDOW.exec(entryOf(readFileSync(file), REGISTRY))[0];
    const Services = { prefs: { getIntPref: (name, otherwise) => otherwise } };
    const done = [];
    const stock = function (context, options) {
      done.push(['stock', this === domWindow.PrintUtils, context.name, options]);
      return 'its browser';
    };
    const domWindow = {
      fullScreen: false,
      resizeBy(x, y) {
        done.push(['resized', this === domWindow, x, y]);
      },
      setTimeout: (act, ms) => done.push(['later', ms, act]),
      PrintUtils: {
        startPrintWindow: stock,
        getPrintSettings: (...asked) => {
          done.push(['settings', ...asked]);
          return { toFileName: '/tmp/kage-print-1-0a/page.pdf' };
        },
      },
    };
    const context = { name: 'tab', browserId: 7, print: ({ toFileName }) => done.push(['print', toFileName]) };
    runInNewContext(`{${statements}}`, { domWindow, Services });
    const { PrintUtils } = domWindow;

    // A page's own print is the browser's as before, and what it returns.
    const own = { windowDotPrintOpenWindowInfo: {} };
    assert.equal(PrintUtils.startPrintWindow(context, own), 'its browser');
    assert.deepEqual(done.splice(0), [['stock', true, 'tab', own]]);

    PrintUtils.startPrintWindow(context);
    const [settings, later] = done.splice(0);
    assert.deepEqual(settings, ['settings', '', false]);
    assert.deepEqual(later.slice(0, 2), ['later', 0]);
    later[2]();
    assert.deepEqual(done.splice(0), [['print', '/tmp/kage-print-1-0a/keys-7.pdf']]);

    domWindow.resizeBy(1, 2);
    domWindow.fullScreen = true;
    domWindow.resizeBy(3, 4);
    assert.deepEqual(done, [['resized', true, 1, 2]]);
  });
});

test('moves a window that opens behind the menu bar below it, and no other', () => {
  const before = archiveOf(ENTRIES);
  withArchive(before, ({ file, run }) => {
    const from = sha256(before);
    assert.equal(run('--from', from, '--to', resultOf(run, from)).status, 0);
    const statements = WINDOW.exec(entryOf(readFileSync(file), REGISTRY))[0];
    /** Where a window that opens at a place is moved to, with these preferences. */
    const moved = (preferences, screenX, screenY) => {
      const to = [];
      const domWindow = {
        screenX,
        screenY,
        PrintUtils: {},
        moveTo(x, y) {
          to.push([this === domWindow, x, y]);
        },
      };
      const Services = {
        prefs: { getIntPref: (name, otherwise) => preferences[name] ?? otherwise },
      };
      runInNewContext(`{${statements}}`, { domWindow, Services });
      return to;
    };
    const bar = { 'kage.menu_bar': 25 };
    assert.deepEqual(moved(bar, 0, 0), [[true, 0, 25]]);
    assert.deepEqual(moved(bar, 300, 24), [[true, 300, 25]]);
    assert.deepEqual(moved(bar, 0, 25), []);
    assert.deepEqual(moved(bar, 300, 200), []);
    // Without a menu bar every window stays, also one above the screen.
    assert.deepEqual(moved({}, 0, 0), []);
    assert.deepEqual(moved({}, 300, -10), []);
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
