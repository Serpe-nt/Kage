import { describe, expect, it } from 'vitest';

import {
  DisplayPool,
  FIRST_DISPLAY,
  keyboardLayoutOf,
  languageAndRegionOf,
  setxkbmapArguments,
  startXvfb,
} from './display.js';
import { EngineError } from './engine.js';
import { X11Connection } from './x11/connection.js';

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
    const pool = new DisplayPool();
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
    const number = new DisplayPool().acquire();
    const error: unknown = await startXvfb(number, { width: 0, height: 0, depth: 7 }).catch(
      (thrown: unknown) => thrown,
    );
    expect(error).toBeInstanceOf(EngineError);
    expect((error as EngineError).code).toBe('browser_launch_failed');
    expect((error as EngineError).message).toContain('Xvfb');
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

  it('gives a display its layout and its work area, and says so when it cannot', async () => {
    const pool = new DisplayPool();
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
  });
});
