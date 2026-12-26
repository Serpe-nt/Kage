import { existsSync } from 'node:fs';
import { chmod, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';

import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from 'vitest';

import {
  COMMAND_KEYCODE,
  DisplayPool,
  FIRST_DISPLAY,
  keyboardLayoutOf,
  languageAndRegionOf,
  setxkbmapArguments,
  startXvfb,
} from './display.js';
import { EngineError } from './engine.js';
import { ownDisplays, type OwnDisplays } from './testing/displays.js';
import { X11Connection } from './x11/connection.js';

/**
 * The numbers of this file: for every test that names one or says which one
 * comes next. Another suite may run beside this one (F376).
 */
let own: OwnDisplays;

beforeAll(async () => {
  own = await ownDisplays(4);
});

afterAll(async () => {
  await own.release();
});

describe('displays', () => {
  it('hands out free display numbers and takes them back', () => {
    const busy = new Set([FIRST_DISPLAY + 1]);
    const pool = new DisplayPool((display) => !busy.has(display));
    expect(pool.acquire()).toBe(FIRST_DISPLAY);
    // The next number is in use on the machine and is skipped.
    expect(pool.acquire()).toBe(FIRST_DISPLAY + 2);
    pool.release(FIRST_DISPLAY);
    expect(pool.acquire()).toBe(FIRST_DISPLAY);
  });

  it('gives up when no display number is free', () => {
    const pool = new DisplayPool(() => false);
    expect(() => pool.acquire()).toThrow(
      expect.objectContaining({ code: 'browser_launch_failed' }) as Error,
    );
    expect(new DisplayPool().acquire()).toBeGreaterThanOrEqual(FIRST_DISPLAY);
  });

  it('starts an X server with the asked geometry and stops it', async () => {
    const pool = new DisplayPool(own.isFree);
    const number = pool.acquire();
    const display = await startXvfb(number, { width: 1366, height: 768, depth: 24 });
    expect(display.name).toBe(`:${number}`);
    await display.stop();
    await display.stop();
    pool.release(number);
  });

  it('starts two displays at once from two pools that know nothing of each other, each its own', async () => {
    // Two vitest workers, or two sidecars on one host: both pools hand out
    // the same first free number. Until the display race of #52 the one
    // whose Xvfb lost found the other's socket, called the display up and
    // went on to prepare the other's server (or failed: "Xvfb exited").
    const geometry = { width: 1366, height: 768, depth: 24 };
    const started = await Promise.all(
      [0, 1].map(() => new DisplayPool().start(geometry, { layout: 'de' })),
    );
    try {
      const [first, second] = started;
      expect(first?.number).not.toBe(second?.number);
      for (const { display } of started) {
        const connection = await X11Connection.connect(display.name);
        expect(connection.setup.width).toBe(1366);
        connection.close();
      }
    } finally {
      for (const { display } of started) {
        await display.stop();
      }
    }
  });

  it('reports an X server that cannot start', async () => {
    const number = new DisplayPool(own.isFree).acquire();
    const error: unknown = await startXvfb(number, { width: 0, height: 0, depth: 7 }).catch(
      (thrown: unknown) => thrown,
    );
    expect(error).toBeInstanceOf(EngineError);
    expect((error as EngineError).code).toBe('browser_launch_failed');
    expect((error as EngineError).message).toContain('Xvfb');
  });
});

/** How far a stand-in for the X server comes before it hangs. */
type Hangs = 'before its lock' | 'before its socket' | 'before it answers';

/** The stand-in: it does what Xvfb does up to there, and then nothing, not even for a `SIGTERM`. */
const STAND_IN = `
const { linkSync, mkdirSync, writeFileSync } = require('node:fs');
const [, , hangs, name] = process.argv;
const number = name.slice(1);
process.on('SIGTERM', () => {});
process.stderr.write('a first line\\nreading libLLVM\\n');
setInterval(() => {}, 1000);
writeFileSync('/tmp/.tX' + number + '-lock', String(process.pid).padStart(10) + '\\n');
if (hangs !== 'before its lock') {
  linkSync('/tmp/.tX' + number + '-lock', '/tmp/.X' + number + '-lock');
}
if (hangs === 'before it answers') {
  mkdirSync('/tmp/.X11-unix', { recursive: true });
  require('node:net').createServer(() => {}).listen('/tmp/.X11-unix/X' + number);
}
`;

describe('an X server that does not come up (F296)', () => {
  const geometry = { width: 640, height: 480, depth: 24 };
  // Room for the stand-in, a Node process, to come as far as it is to.
  const within = 2000;
  const cleanups: (() => Promise<void>)[] = [];

  beforeAll(async () => {
    // The first start on a machine is the slow one: the real server comes
    // up in `within` after it.
    const { display } = await new DisplayPool().start(geometry);
    await display.stop();
  }, 30_000);

  afterEach(async () => {
    vi.unstubAllEnvs();
    for (const cleanup of cleanups.splice(0)) {
      await cleanup();
    }
  });

  /**
   * Puts an `Xvfb` first in the path that runs `script` the first `times`
   * and is the real one after that. Returns the numbers it was started with.
   */
  const standIn = async (script: string, times: number) => {
    const dir = await mkdtemp(path.join(tmpdir(), 'kage-xvfb-'));
    cleanups.push(() => rm(dir, { recursive: true, force: true }));
    const before = process.env['PATH'] ?? '';
    const log = path.join(dir, 'started');
    await writeFile(path.join(dir, 'stand-in.cjs'), STAND_IN);
    await writeFile(log, '');
    await writeFile(
      path.join(dir, 'Xvfb'),
      `#!/bin/sh
echo "$1" >> '${log}'
if [ "$(wc -l < '${log}')" -gt ${String(times)} ]; then PATH='${before}' exec Xvfb "$@"; fi
${script.replaceAll('NODE', `'${process.execPath}' '${path.join(dir, 'stand-in.cjs')}'`)}
`,
    );
    await chmod(path.join(dir, 'Xvfb'), 0o755);
    vi.stubEnv('PATH', `${dir}:${before}`);
    return async () => (await readFile(log, 'utf8')).trim().split('\n');
  };
  const hanging = (hangs: Hangs) => `exec NODE '${hangs}' "$@"`;
  const left = (name: string | undefined) =>
    ['/tmp/.X11-unix/X', '/tmp/.X', '/tmp/.tX']
      .map((file) => `${file}${name?.slice(1) ?? ''}${file.endsWith('unix/X') ? '' : '-lock'}`)
      .filter((file) => existsSync(file));

  const STAGES: readonly (readonly [Hangs, RegExp])[] = [
    ['before its lock', /\(no lock of its own; its last line: reading libLLVM\)$/],
    ['before its socket', /\(lock after \d+ ms, no socket; its last line: reading libLLVM\)$/],
    [
      'before it answers',
      /\(lock after \d+ ms, socket after \d+ ms, no answer; its last line: reading libLLVM\)$/,
    ],
  ];

  for (const [hangs, says] of STAGES) {
    it(
      `says how far one came that hangs ${hangs}, ends it and leaves its number free`,
      { timeout: 15_000 },
      async () => {
        const started = await standIn(hanging(hangs), 1);
        const number = new DisplayPool(own.isFree).acquire();
        const begun = Date.now();
        const error = await startXvfb(number, geometry, {}, within).catch(
          (thrown: unknown) => thrown,
        );
        expect(error).toMatchObject({ code: 'browser_launch_failed' });
        expect((error as EngineError).message).toMatch(
          /^Xvfb :\d+ did not come up within 2000 ms /,
        );
        expect((error as EngineError).message).toMatch(says);
        // It is not asked to end first, which would take 2 s more.
        expect(Date.now() - begun).toBeLessThan(within + 1900);
        expect(await started()).toEqual([`:${String(number)}`]);
        expect(left(`:${String(number)}`)).toEqual([]);
      },
    );

    it(
      `starts another on another number where the first hangs ${hangs}`,
      { timeout: 15_000 },
      async () => {
        const started = await standIn(hanging(hangs), 1);
        const pool = new DisplayPool(own.isFree, within);
        const { number, display } = await pool.start(geometry);
        try {
          const [first, second, ...more] = await started();
          expect([second, more]).toEqual([display.name, []]);
          expect(first).not.toBe(second);
          expect(display.name).toBe(`:${String(number)}`);
          const connection = await X11Connection.connect(display.name);
          expect(connection.setup.width).toBe(640);
          connection.close();
          // The number of the one that hung is given out again.
          expect(left(first)).toEqual([]);
          expect(`:${String(pool.acquire())}`).toBe(first);
        } finally {
          await display.stop();
        }
      },
    );
  }

  it(
    'gives up after the second one, says so of both and gives both numbers back',
    { timeout: 15_000 },
    async () => {
      const started = await standIn(hanging('before it answers'), 9);
      const pool = new DisplayPool(own.isFree, within);
      const begun = Date.now();
      const error = await pool.start(geometry).catch((thrown: unknown) => thrown);
      expect(Date.now() - begun).toBeLessThan(2 * within + 1900);
      const [first, second, ...more] = await started();
      expect(more).toEqual([]);
      expect(error).toMatchObject({ code: 'browser_launch_failed' });
      expect((error as EngineError).message).toMatch(
        new RegExp(
          `^Xvfb ${String(second)} did not .*no answer.*; before it, Xvfb ${String(first)} did not .*no answer`,
        ),
      );
      expect([`:${String(pool.acquire())}`, `:${String(pool.acquire())}`]).toEqual([first, second]);
    },
  );

  it('fails at once where the server ends with an error or is missing', async () => {
    const started = await standIn('echo "no screens found" >&2; exit 1', 9);
    const begun = Date.now();
    await expect(new DisplayPool(own.isFree).start(geometry)).rejects.toThrow(
      /exited with 1: no screens found$/,
    );
    expect(await started()).toHaveLength(1);
    vi.stubEnv('PATH', '/nonexistent');
    await expect(new DisplayPool(own.isFree).start(geometry)).rejects.toThrow(
      /could not be started: .*ENOENT/,
    );
    expect(Date.now() - begun).toBeLessThan(2000);
  });

  it('passes over a number whose lock another server is just writing, or left unfinished', async () => {
    const free = new DisplayPool(own.isFree).acquire();
    const lock = `/tmp/.tX${String(free)}-lock`;
    await writeFile(lock, '    999999\n');
    cleanups.push(() => rm(lock, { force: true }));
    expect(new DisplayPool(own.isFree).acquire()).not.toBe(free);
  });
});

describe('keyboard layouts', () => {
  it('gives a locale the layout of its country, a language its main one, the rest the common one', () => {
    expect(keyboardLayoutOf('de-DE', 'linux')).toBe('de');
    expect(keyboardLayoutOf('de-AT', 'linux')).toBe('at');
    expect(keyboardLayoutOf('en-GB', 'linux')).toBe('gb');
    expect(keyboardLayoutOf('fr-FR', 'linux')).toBe('fr');
    expect(keyboardLayoutOf('it-IT', 'linux')).toBe('it');
    expect(keyboardLayoutOf('fr', 'linux')).toBe('fr');
    expect(keyboardLayoutOf('en', 'linux')).toBe('us');
    expect(keyboardLayoutOf('ja-JP', 'linux')).toBe('us');
  });

  it('gives a display the Command key of a Mac, and leaves its other keys as they are (F529)', async () => {
    const pool = new DisplayPool(own.isFree);
    const rowsOf = async (commandKey: boolean) => {
      const { number, display } = await pool.start(
        { width: 1280, height: 800, depth: 24 },
        { layout: 'de', commandKey },
      );
      const connection = await X11Connection.connect(display.name);
      try {
        const rows = await connection.keyboardMapping();
        return rows.map((row) => row.filter((keysym) => keysym !== 0));
      } finally {
        connection.close();
        await display.stop();
        pool.release(number);
      }
    };
    const [others = [], macs = []] = [await rowsOf(false), await rowsOf(true)];
    const at = COMMAND_KEYCODE - 8;
    expect(new Set(others[at])).toEqual(new Set([0xffeb]));
    expect(new Set(macs[at])).toEqual(new Set([0xffe7]));
    expect(macs.toSpliced(at, 1)).toEqual(others.toSpliced(at, 1));
  });

  it('gives a display its layout and its work area, and says so when it cannot', async () => {
    const pool = new DisplayPool(own.isFree);
    const number = pool.acquire();
    const display = await startXvfb(
      number,
      { width: 1280, height: 800, depth: 24 },
      { layout: 'de', workArea: { x: 0, y: 32, width: 1280, height: 768 } },
    );
    try {
      const connection = await X11Connection.connect(display.name);
      // On a German keyboard the key right of T is Z: key code 29 carries z, not y.
      const rows = await connection.keyboardMapping();
      expect(rows[29 - connection.setup.minKeycode]?.[0]).toBe('z'.charCodeAt(0));
      expect(connection.setup).toMatchObject({ width: 1280, height: 800 });
      connection.close();
    } finally {
      await display.stop();
      pool.release(number);
    }
    const second = pool.acquire();
    const error: unknown = await startXvfb(
      second,
      { width: 800, height: 600, depth: 24 },
      { layout: 'nosuchlayout' },
    ).catch((thrown: unknown) => thrown);
    pool.release(second);
    expect(error).toBeInstanceOf(EngineError);
    expect((error as EngineError).message).toContain('could not be prepared');
    expect(() => setxkbmapArguments('no-such-layout')).toThrow(/not a keyboard layout/);
    expect(setxkbmapArguments('ch(fr)')).toEqual(['-layout', 'ch', '-variant', 'fr']);
    expect(setxkbmapArguments('de')).toEqual(['-layout', 'de']);
  });

  /**
   * Every locale a persona's place gives it (kage-core `persona/locale.rs`,
   * `resolve`; `en-JP` stands for a country the table does not know), and
   * some an operator may declare (`egress.direct.locale`), with the layout
   * its people type on.
   */
  const LAYOUTS: Readonly<Record<string, string>> = {
    'de-AT': 'at',
    'nl-BE': 'be',
    'fr-BE': 'be',
    'en-CA': 'us',
    'fr-CA': 'ca(fr)',
    'de-CH': 'ch',
    'fr-CH': 'ch(fr)',
    'it-CH': 'ch(fr)',
    'de-DE': 'de',
    'es-ES': 'es',
    'fr-FR': 'fr',
    'en-GB': 'gb',
    'en-IE': 'ie',
    'it-IT': 'it',
    'fr-LU': 'ch(fr)',
    'nl-NL': 'us',
    'pl-PL': 'pl',
    'pt-PT': 'pt',
    'ro-RO': 'ro',
    'sv-SE': 'se',
    'en-US': 'us',
    'en-JP': 'us',
    'es-MX': 'latam',
    'es-AR': 'latam',
    'es-419': 'latam',
    'en-MX': 'us',
    'pt-BR': 'br',
    'de-LU': 'de',
    'de-LI': 'ch',
    'sv-FI': 'fi',
    'ro-MD': 'ro',
    'en-AU': 'us',
    'fr-MC': 'fr',
    'es-US': 'latam',
    'lb-LU': 'ch(fr)',
    'sr-Latn-RS': 'us',
    'zh-Hant-TW': 'us',
    de_AT: 'at',
  };

  /**
   * The locales whose people type on another keyboard under Windows than
   * under Linux, with that keyboard (Microsoft's "Default Input Profiles
   * (Input Locales) in Windows"); macOS follows Windows, unsourced. Any
   * other gets the one above (the review of #115).
   */
  const LAYOUTS_OFF_LINUX: Readonly<Record<string, string>> = {
    'ro-RO': 'ro(std)',
    'ro-MD': 'ro(std)',
  };

  it('gives a locale the layout its people type on, by its language and its country (QA round four typing-03)', () => {
    // A Quebec persona typed on France's AZERTY, Swiss French and Italian
    // personas on Swiss German, Luxembourg's French on AZERTY.
    expect(
      Object.fromEntries(
        Object.keys(LAYOUTS).map((locale) => [locale, keyboardLayoutOf(locale, 'linux')]),
      ),
    ).toEqual(LAYOUTS);
  });

  it('gives a persona that claims Windows or macOS the layout those systems give its locale (the review of #115)', () => {
    for (const os of ['windows', 'macos'] as const) {
      expect(
        Object.fromEntries(
          Object.keys(LAYOUTS).map((locale) => [locale, keyboardLayoutOf(locale, os)]),
        ),
      ).toEqual({ ...LAYOUTS, ...LAYOUTS_OFF_LINUX });
      expect(keyboardLayoutOf('ro', os)).toBe('ro(std)');
    }
    // Windows' default for Quebec is the Canadian French keyboard too, not
    // the Canadian Multilingual Standard (it was, up to round 3 of #115).
    for (const os of ['linux', 'windows', 'macos'] as const) {
      expect(keyboardLayoutOf('fr-CA', os)).toBe('ca(fr)');
    }
    expect(keyboardLayoutOf('ro-RO', 'linux')).toBe('ro');
    // A script is not a country: Serbia's Latin is Serbia's, Taiwan's Han is Taiwan's.
    expect(languageAndRegionOf('sr-Latn-RS')).toEqual({ language: 'sr', region: 'rs' });
    expect(languageAndRegionOf('zh-Hant-TW')).toEqual({ language: 'zh', region: 'tw' });
    expect(languageAndRegionOf('es-419')).toEqual({ language: 'es', region: '419' });
    expect(languageAndRegionOf('de_AT')).toEqual({ language: 'de', region: 'at' });
    expect(languageAndRegionOf('fr')).toEqual({ language: 'fr', region: undefined });
    // Read as the country, `Latn` hid Austria: its people type on `at`, not `de`.
    expect(keyboardLayoutOf('de-Latn-AT', 'linux')).toBe('at');
  });

  it('starts a display with every layout a locale can get, each with its own keys (QA round four typing-03)', async () => {
    // A key each layout has where the others do not, plain: by key code
    // (evdev), the symbol (Latin-1 symbols are the code point).
    const sign: Readonly<Record<string, readonly [number, string]>> = {
      at: [29, 'z'],
      be: [24, 'a'],
      br: [47, 'ç'],
      'ca(fr)': [61, 'é'],
      ch: [47, 'ö'],
      'ch(fr)': [47, 'é'],
      de: [29, 'z'],
      es: [47, 'ñ'],
      fi: [47, 'ö'],
      fr: [24, 'a'],
      gb: [94, '\\'],
      ie: [94, '\\'],
      it: [47, 'ò'],
      latam: [47, 'ñ'],
      pl: [38, 'a'],
      pt: [47, 'ç'],
      ro: [38, 'a'],
      'ro(std)': [35, 'î'],
      se: [47, 'ö'],
      us: [29, 'y'],
    };
    expect(Object.keys(sign).sort()).toEqual(
      [...new Set([...Object.values(LAYOUTS), ...Object.values(LAYOUTS_OFF_LINUX)])].sort(),
    );
    const pool = new DisplayPool();
    for (const [layout, [keycode, symbol]] of Object.entries(sign)) {
      const { number, display } = await pool.start(
        { width: 640, height: 480, depth: 24 },
        { layout },
      );
      try {
        const connection = await X11Connection.connect(display.name);
        const rows = await connection.keyboardMapping();
        expect(rows[keycode - connection.setup.minKeycode]?.[0], layout).toBe(
          symbol.codePointAt(0),
        );
        if (layout === 'ca(fr)') {
          // Canadian French is QWERTY: `a` where a US keyboard has it, not AZERTY's `q`.
          expect(rows[38 - connection.setup.minKeycode]?.[0]).toBe('a'.codePointAt(0));
        }
        if (layout === 'ro') {
          // Romanian: `ă` with AltGr on `a` (`abreve`), not the US layout.
          expect(rows[38 - connection.setup.minKeycode]?.[4]).toBe(0x1e3);
        }
        connection.close();
      } finally {
        await display.stop();
        pool.release(number);
      }
    }
  }, 30_000);
});
