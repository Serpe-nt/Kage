/**
 * The second generator on its installed model (ADR 0019; `just
 * setup-camoufox` installs it). No browser starts here:
 * `official-persona.integration.test.ts` reads personas back.
 */
import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import net from 'node:net';

import type { ClaimedOs, GeneratePersonaRequest } from '@kage/contract';
import type { EngineError, FingerprintDocument } from '@kage/engine-core';
import { toConfig } from 'camoufox/dist/webgl.js';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';

import {
  DEFAULT_FPGEN_MODEL_DIR,
  DEVICE_CHECKS,
  MOST_DRAWS,
  OFFICIAL_SCREENS,
  OfficialGenerator,
  detectHost,
  generatedOf,
  officialGeneratorId,
  refusedBy,
  shownWindow,
  type HostFacts,
  type RecordedDevice,
  type ScreenSize,
} from './index.js';

const modelDir = process.env['SIDECAR_FPGEN_MODEL_DIR'] ?? DEFAULT_FPGEN_MODEL_DIR;
const seedOf = (text: string) => createHash('sha256').update(text).digest('hex');
const CLASSES = (['windows', 'macos'] as const).flatMap((os) =>
  OFFICIAL_SCREENS[os].map((size) => [os, `${size.width}x${size.height}`, size] as const),
);

let generator: OfficialGenerator;
let host: HostFacts;
const connections: string[] = [];

/** What the model records of a WebGL context, as far as a test compares it. */
interface Context {
  supportedExtensions: string[];
  params: Record<string, { value: unknown }>;
}

/** The launcher's functions as the generator holds them, to look at or to stand in for one. */
interface Parts {
  generate: (conditions: Record<string, unknown>) => Record<string, unknown>;
  trace: (
    target: string,
    conditions: Record<string, unknown>,
  ) => { value: unknown; probability: number }[];
  webglForGpu: (...of: unknown[]) => Record<string, unknown>;
  validate: (config: unknown, os: string) => { rule: string }[];
}
const partsOf = (of: OfficialGenerator) => (of as unknown as { launcher: Parts }).launcher;

const request = (
  os: ClaimedOs,
  size: ScreenSize,
  seed: string,
  change: Partial<GeneratePersonaRequest> = {},
): GeneratePersonaRequest => ({
  seed: seedOf(seed),
  claimed_os: os,
  languages: ['de', 'en-US', 'en'],
  generator: 'camoufox',
  screen: {
    min_width: size.width,
    max_width: size.width,
    min_height: size.height,
    max_height: size.height,
  },
  ...change,
});

beforeAll(async () => {
  // The network is watched from before the launcher is loaded: neither
  // loading it nor drawing with it may try a connection.
  vi.stubGlobal('fetch', (input: unknown) => {
    connections.push(String(input));
    return Promise.reject(new Error('no network in this test'));
  });
  vi.spyOn(net.Socket.prototype, 'connect').mockImplementation(function (this: net.Socket) {
    connections.push('socket');
    return this;
  });
  generator = await OfficialGenerator.load(modelDir);
  host = await detectHost(process.env['SIDECAR_CAMOUFOX_DIR']);
}, 60_000);

afterEach(() => {
  expect(connections).toEqual([]);
});

describe('the screens of the installed model', () => {
  /** The sizes of a class's windows that pass the checks, each once: as recorded, and as the launch plan has them shown. */
  const sizesOf = (os: ClaimedOs, size: ScreenSize) => {
    const passing = generator.recordedWindows(os, size).filter(({ window }) => {
      const device = {
        window,
        screen: { ...size, colorDepth: 24, pixelDepth: 24 },
      } as unknown as RecordedDevice;
      const checks = DEVICE_CHECKS.filter(({ name }) =>
        ['pixel_ratio', 'window_position'].includes(name),
      );
      expect(checks).toHaveLength(2);
      return refusedBy(checks, device, { os, major: 156 }).length === 0;
    });
    const recorded = new Set<string>();
    const shown = new Set<string>();
    for (const { window } of passing) {
      recorded.add(JSON.stringify([window.outerWidth, window.outerHeight]));
      const config = shownWindow(os, {
        'screen.width': size.width,
        'screen.height': size.height,
        'window.outerWidth': window.outerWidth,
        'window.outerHeight': window.outerHeight,
      });
      shown.add(JSON.stringify([config['window.outerWidth'], config['window.outerHeight']]));
    }
    return { recorded: recorded.size, shown: shown.size };
  };

  /** What a class needs (ADR 0019): three sizes as recorded, and two of them as a page sees them. */
  const isOffered = (sizes: ReturnType<typeof sizesOf>) => sizes.recorded >= 3 && sizes.shown >= 2;

  it('have as many sizes as ADR 0019 says', () => {
    const counted = CLASSES.map(([os, name, size]) => [os, name, sizesOf(os, size)]);
    expect(counted).toEqual([
      ['windows', '1920x1080', { recorded: 6, shown: 5 }],
      ['windows', '2560x1440', { recorded: 3, shown: 2 }],
      ['windows', '3440x1440', { recorded: 3, shown: 3 }],
    ]);
  });

  it("are all of Kage's own classes that have enough, and no other", async () => {
    const source = await readFile(
      new URL('../../../../crates/kage-core/src/persona/screen.rs', import.meta.url),
      'utf8',
    );
    for (const [os, name] of [
      ['windows', 'FIREFOX_WINDOWS'],
      ['macos', 'FIREFOX_MACOS'],
    ] as const) {
      const body = new RegExp(`const ${name}: &\\[ScreenClass\\] = &\\[([^\\]]*)\\]`).exec(
        source,
      )?.[1];
      const classes = [...(body ?? '').matchAll(/class\((\d+), (\d+), \d+\)/g)].map(
        ([, width, height]) => ({ width: Number(width), height: Number(height) }),
      );
      expect(classes).toHaveLength(5);
      const recorded = classes.filter((size) => {
        try {
          return generator.recordedWindows(os, size).length > 0;
        } catch {
          // The model has no device of this size.
          return false;
        }
      });
      // A list that is empty because nothing could be read would prove nothing.
      expect(recorded.length, os).toBeGreaterThanOrEqual(3);
      const having = recorded.filter((size) => isOffered(sizesOf(os, size)));
      expect(having).toEqual(OFFICIAL_SCREENS[os]);
    }
  });
});

describe('a generated persona', () => {
  it.each(CLASSES)(
    'is a device that was recorded: %s %s',
    (os, _name, size) => {
      const system = { windows: 'Windows', macos: 'macOS', linux: 'Linux' }[os];
      const windows = new Set(
        generator
          .recordedWindows(os, size)
          .map(({ window: w }) => [w.outerWidth, w.outerHeight, w.screenX, w.screenY].join()),
      );
      const { trace } = partsOf(generator);
      const processors = new Map<string, unknown[]>();
      const shapes = new Set<string>();
      for (let index = 0; index < 40; index += 1) {
        const document = generator.generate(request(os, size, `${os}-${index}`), host);
        const { config } = generatedOf(document);
        expect(document.native.screen).toMatchObject({ ...size, dpr: 1 });
        expect(document.claimed_os).toBe(os);
        expect(document.browser_version).toBe(host.version);
        expect(document.generator).toBe(officialGeneratorId(host));
        const place = ['outerWidth', 'outerHeight', 'screenX', 'screenY']
          .map((key) => String(config[`window.${key}`] as number))
          .join();
        expect(windows, place).toContain(place);
        shapes.add(place);
        // The card and the processors are of one device.
        const renderer = config['webGl:renderer'] as string;
        if (!processors.has(renderer)) {
          processors.set(
            renderer,
            trace('navigator.hardwareConcurrency', {
              browser: 'Firefox',
              os: system,
              // Conditions are asked in lower case.
              gpu: (gpu: { renderer: string }) => gpu.renderer === renderer.toLowerCase(),
            }).map(({ value }) => value),
          );
        }
        expect(processors.get(renderer), renderer).toContain(
          config['navigator.hardwareConcurrency'],
        );
        // What the browser works out, and what no page can read, is not in it.
        expect(
          Object.keys(config).filter((key) => /avail|Labels|Groups|inner|headers/.test(key)),
        ).toEqual([]);
        expect([0, 1, 5]).toContain(config['navigator.maxTouchPoints']);
        expect((config['fonts'] as string[]).length).toBeGreaterThan(50);
        expect(config['fonts']).not.toContain('GB18030 Bitmap');
        expect((config['voices'] as unknown[]).length).toBeGreaterThan(0);
      }
      expect(shapes.size).toBeGreaterThanOrEqual(3);
    },
    120_000,
  );

  it('is the same again from its seed, byte for byte, and another from another', () => {
    const size = { width: 1920, height: 1080 };
    const make = (seed: string) =>
      JSON.stringify(generator.generate(request('windows', size, seed), host));
    const first = make('one');
    Math.random();
    expect(make('one')).toBe(first);
    expect(make('two')).not.toBe(first);
  }, 60_000);

  it('has fonts and voices of its own, voices in its language', () => {
    const size = { width: 1920, height: 1080 };
    const configs = Array.from(
      { length: 12 },
      (_, index) =>
        generatedOf(generator.generate(request('windows', size, `lists-${index}`), host)).config,
    );
    expect(new Set(configs.map(({ fonts }) => JSON.stringify(fonts))).size).toBeGreaterThan(6);
    for (const { voices } of configs) {
      expect((voices as { lang: string }[]).some(({ lang }) => lang.startsWith('de'))).toBe(true);
    }
  }, 60_000);

  // ADR 0019 names these as the only WebGL values that are not the
  // record's. The launcher writes them, so another version of it could
  // write others.
  it.each([
    ['windows', 'win'],
    ['macos', 'mac'],
  ] as const)(
    'takes a card of %s as recorded but for what Firefox 156 changed',
    (os, short) => {
      const gone = [
        'WEBGL_multi_draw',
        'WEBGL_clip_cull_distance',
        'EXT_texture_norm16',
        'WEBGL_compressed_texture_etc1',
        ...(os === 'macos' ? ['OVR_multiview2'] : []),
      ];
      let compared = 0;
      for (const { value } of partsOf(generator).trace('webgl2', {
        browser: 'Firefox',
        os: os === 'macos' ? 'macOS' : 'Windows',
      })) {
        const recorded = value as Context;
        if (Array.isArray(value)) {
          continue;
        }
        const one = {
          ...recorded,
          params: { ...recorded.params, '33902': { value: 'another profile' } },
        };
        const config = toConfig(one as never, recorded, short);
        for (const [prefix, context] of [
          ['webGl', one],
          ['webGl2', recorded],
        ] as const) {
          const kept = context.supportedExtensions.filter((name) => !gone.includes(name));
          const had = config[`${prefix}:supportedExtensions`] as string[];
          expect(had.filter((name) => !kept.includes(name))).toEqual(
            os === 'windows' && !kept.includes('EXT_depth_clamp') ? ['EXT_depth_clamp'] : [],
          );
          expect(kept.filter((name) => !had.includes(name))).toEqual([]);
          const parameters = Object.fromEntries(
            Object.entries(context.params).map(([name, param]) => [name, param.value]),
          );
          parameters['33902'] = recorded.params['33902']?.value;
          expect(config[`${prefix}:parameters`]).toEqual(parameters);
        }
        compared += 1;
      }
      expect(compared).toBeGreaterThan(5);
    },
    60_000,
  );

  // Every value of a document that a record has, against that record: a
  // launcher that changed one on the way would do it unnoticed otherwise.
  it.each(CLASSES)(
    'puts the values of %s %s into the document as they were recorded',
    (os, _name, size) => {
      const parts = partsOf(generator);
      const { generate } = parts;
      let last: Record<string, Record<string, unknown>> = {};
      const spy = vi.spyOn(parts, 'generate').mockImplementation((conditions) => {
        const record = generate(conditions);
        // A copy, taken before anything else could write into it.
        last = structuredClone(record) as typeof last;
        return record;
      });
      try {
        for (let index = 0; index < 25; index += 1) {
          const { config } = generatedOf(
            generator.generate(request(os, size, `recorded-${index}`), host),
          );
          const taken = Object.fromEntries(
            Object.entries(config).filter(([key]) =>
              /^(navigator|screen|window)\.|^webGl:(vendor|renderer)$/.test(key),
            ),
          );
          const { navigator, screen, window, gpu } = last;
          const touch = Number(navigator?.['maxTouchPoints']);
          expect(taken).toEqual({
            // The two that Firefox 156 answers otherwise (ADR 0019).
            'navigator.userAgent': String(navigator?.['userAgent'])
              .replace(/rv:\d+\.0/, 'rv:156.0')
              .replace(/Firefox\/\d+\.0/, 'Firefox/156.0'),
            'navigator.maxTouchPoints': touch > 1 ? 5 : touch,
            'navigator.appVersion': navigator?.['appVersion'],
            'navigator.platform': navigator?.['platform'],
            'navigator.oscpu': navigator?.['oscpu'],
            'navigator.hardwareConcurrency': navigator?.['hardwareConcurrency'],
            'screen.width': screen?.['width'],
            'screen.height': screen?.['height'],
            'screen.colorDepth': screen?.['colorDepth'],
            'screen.pixelDepth': screen?.['pixelDepth'],
            'window.outerWidth': window?.['outerWidth'],
            'window.outerHeight': window?.['outerHeight'],
            'window.screenX': window?.['screenX'],
            'window.screenY': window?.['screenY'],
            'webGl:vendor': gpu?.['vendor'],
            'webGl:renderer': gpu?.['renderer'],
          });
        }
      } finally {
        spy.mockRestore();
      }
    },
    60_000,
  );

  it('is refused with the names of the checks and how often each refused', () => {
    const size = { width: 1920, height: 1080 };
    const parts = partsOf(generator);
    const { generate } = parts;
    let drawn = 0;
    // Every device is scaled, and every other window is one that is not taken.
    const spy = vi.spyOn(parts, 'generate').mockImplementation((conditions) => {
      const record = generate(conditions) as unknown as { window: Record<string, number> };
      drawn += 1;
      const window = { outerWidth: 1000, outerHeight: 800, screenX: drawn % 2 === 0 ? 1920 : 0 };
      return { ...record, window: { ...window, screenY: 0, devicePixelRatio: 1.5 } };
    });
    try {
      generator.generate(request('windows', size, 'refused'), host);
      expect.unreachable();
    } catch (error) {
      expect((error as EngineError).code).toBe('invalid_request');
      expect((error as EngineError).message).toMatch(
        /no device of 20 drawn .* refused by pixel_ratio 20, window_position 10/,
      );
    } finally {
      spy.mockRestore();
    }
    expect(drawn).toBe(MOST_DRAWS);
  }, 60_000);

  it('is refused by its WebGL values and by the rules of the launcher', () => {
    const parts = partsOf(generator);
    const { webglForGpu } = parts;
    const make = () =>
      generator.generate(request('windows', { width: 1920, height: 1080 }, 'late checks'), host);
    const lists = vi.spyOn(parts, 'webglForGpu').mockImplementation((...of) => ({
      ...webglForGpu(...of),
      'webGl:supportedExtensions': [],
    }));
    try {
      expect(make).toThrow(/webgl_extensions/);
    } finally {
      lists.mockRestore();
    }
    const rules = vi.spyOn(parts, 'validate').mockReturnValue([{ rule: 'a-rule-of-its-own' }]);
    try {
      expect(make).toThrow(/a_rule_of_its_own/);
    } finally {
      rules.mockRestore();
    }
    expect(make).not.toThrow();
  }, 60_000);

  it('records which draw it was: the ones before were refused whole', () => {
    const size = { width: 2560, height: 1440 };
    const draws = Array.from(
      { length: 20 },
      (_, index) =>
        generatedOf(generator.generate(request('windows', size, `draws-${index}`), host)).draw ??
        -1,
    );
    expect(Math.min(...draws)).toBe(0);
    expect(Math.max(...draws)).toBeGreaterThan(0);
  }, 60_000);

  it('is not made for a screen or a system it has no devices for', () => {
    const refused = (
      os: ClaimedOs,
      size: ScreenSize,
      change: Partial<GeneratePersonaRequest> = {},
    ) => {
      try {
        generator.generate(request(os, size, 'none', change), host);
      } catch (error) {
        return `${(error as EngineError).code}: ${(error as EngineError).message}`;
      }
      return 'made';
    };
    expect(refused('windows', { width: 1600, height: 900 })).toMatch(
      /^invalid_request: .*1920x1080, 2560x1440, 3440x1440/,
    );
    for (const os of ['macos', 'linux'] as const) {
      expect(refused(os, { width: 1920, height: 1080 })).toMatch(/none for this system/);
    }
    expect(refused('windows', { width: 1920, height: 1080 }, { browser_major: 146 })).toMatch(
      /^browser_major_mismatch/,
    );
    // Without bounds it takes one of its own classes.
    const { screen, ...open } = request('windows', { width: 1920, height: 1080 }, 'open');
    expect(screen).toBeDefined();
    const document: FingerprintDocument = generator.generate(open, host);
    expect(OFFICIAL_SCREENS.windows).toContainEqual({
      width: document.native.screen.width,
      height: document.native.screen.height,
    });
  });
});
