/**
 * The second generator's checks and pins (ADR 0019), on written devices:
 * nothing here needs its model. What the installed model gives is in
 * `official-generator.integration.test.ts`.
 */
import { mkdtemp, mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import path from 'node:path';

import type { ClaimedOs, GeneratePersonaRequest } from '@kage/contract';
import { silentLog } from '@kage/engine-core';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';

import {
  CAMOUFOX_RELEASE,
  CAMOUFOX_VERSION,
  CONFIG_CHECKS,
  DEVICE_CHECKS,
  FPGEN_MODEL_FILES,
  FPGEN_MODEL_SHA256,
  FPGEN_MODEL_STAMP,
  FPGEN_MODEL_TAG,
  OFFICIAL_SCREENS,
  createEngine,
  currentUserAgent,
  recordedDevice,
  refusedBy,
  shownFamilies,
  verifyFpgenModel,
  type CamoufoxConfig,
  type RecordedDevice,
} from './index.js';

const require = createRequire(import.meta.url);
const repo = new URL('../../../../', import.meta.url);
const read = (file: string) => readFile(new URL(file, repo), 'utf8');
const packageDir = path.join(path.dirname(require.resolve('camoufox')), '..');

const NVIDIA = 'ANGLE (NVIDIA, NVIDIA GeForce GTX 980 Direct3D11 vs_5_0 ps_5_0), or similar';
const OLD_NVIDIA = 'ANGLE (NVIDIA, NVIDIA GeForce 8800 GTX Direct3D11 vs_5_0 ps_5_0), or similar';

const WINDOWS: RecordedDevice = {
  navigator: {
    userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:146.0) Gecko/20100101 Firefox/146.0',
    appVersion: '5.0 (Windows)',
    platform: 'Win32',
    oscpu: 'Windows NT 10.0; Win64; x64',
    hardwareConcurrency: 16,
    maxTouchPoints: 0,
  },
  screen: { width: 1920, height: 1080, colorDepth: 24, pixelDepth: 24 },
  // Maximised, with the frame over every edge.
  window: { outerWidth: 1936, outerHeight: 1048, screenX: -8, screenY: -8, devicePixelRatio: 1 },
  gpu: { vendor: 'Google Inc. (NVIDIA)', renderer: NVIDIA },
};
const MACOS: RecordedDevice = {
  navigator: {
    userAgent:
      'Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:148.0) Gecko/20100101 Firefox/148.0',
    appVersion: '5.0 (Macintosh)',
    platform: 'MacIntel',
    oscpu: 'Intel Mac OS X 10.15',
    hardwareConcurrency: 8,
    maxTouchPoints: 0,
  },
  screen: { width: 1920, height: 1080, colorDepth: 30, pixelDepth: 30 },
  window: { outerWidth: 1512, outerHeight: 981, screenX: 0, screenY: 0, devicePixelRatio: 1 },
  gpu: { vendor: 'Apple', renderer: 'Apple M1, or similar' },
};

type Change = { [Part in keyof RecordedDevice]?: Partial<RecordedDevice[Part]> };
const changed = (device: RecordedDevice, change: Change): RecordedDevice => ({
  navigator: { ...device.navigator, ...change.navigator },
  screen: { ...device.screen, ...change.screen },
  window: { ...device.window, ...change.window },
  gpu: { ...device.gpu, ...change.gpu },
});
const refusals = (os: ClaimedOs, change: Change) =>
  refusedBy(DEVICE_CHECKS, changed(os === 'windows' ? WINDOWS : MACOS, change), {
    os,
    major: 156,
  });

describe('the checks of a drawn device', () => {
  it.each<[string, ClaimedOs, Change]>([
    ['a maximised Windows window', 'windows', {}],
    ['a Mac window in the corner', 'macos', {}],
    [
      'a Windows window in the corner',
      'windows',
      { window: { outerWidth: 974, screenX: 0, screenY: 0 } },
    ],
    [
      'a window with a narrower frame',
      'windows',
      { window: { outerWidth: 1934, outerHeight: 1046, screenX: -7, screenY: -7 } },
    ],
    ['two processors', 'windows', { navigator: { hardwareConcurrency: 2 } }],
    [
      'an old card on the widest screen it can drive',
      'windows',
      {
        screen: { width: 2560, height: 1440 },
        window: { outerWidth: 2576, outerHeight: 1408 },
        gpu: { renderer: OLD_NVIDIA },
      },
    ],
  ])('take %s', (_what, os, change) => {
    expect(refusals(os, change)).toEqual([]);
  });

  it.each<[string, string, ClaimedOs, Change]>([
    [
      'user_agent',
      'another browser',
      'windows',
      { navigator: { userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/146.0.0.0' } },
    ],
    [
      'user_agent',
      'another system in the User-Agent',
      'windows',
      { navigator: { userAgent: MACOS.navigator.userAgent } },
    ],
    [
      'user_agent',
      'two versions in one User-Agent',
      'windows',
      {
        navigator: {
          userAgent:
            'Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:109.0) Gecko/20100101 Firefox/146.0',
        },
      },
    ],
    ['system', 'another platform', 'windows', { navigator: { platform: 'Linux x86_64' } }],
    ['system', 'another appVersion', 'macos', { navigator: { appVersion: '5.0 (X11)' } }],
    ['system', 'another oscpu', 'macos', { navigator: { oscpu: 'Intel Mac OS X 10.14' } }],
    ['pixel_ratio', 'a scaled screen', 'windows', { window: { devicePixelRatio: 1.25 } }],
    [
      'window_position',
      'a window wider than the screen',
      'macos',
      { window: { outerWidth: 1921, screenX: 0 } },
    ],
    [
      'window_position',
      'a window on the monitor to the right',
      'windows',
      { window: { screenX: 1912, screenY: -8 } },
    ],
    [
      'window_position',
      'a window on the monitor to the left',
      'windows',
      { window: { screenX: -1928, screenY: -8 } },
    ],
    [
      'window_position',
      'a window elsewhere on its screen',
      'windows',
      { window: { outerWidth: 516, outerHeight: 400, screenX: 40, screenY: 40 } },
    ],
    [
      'window_position',
      'a window at the upper edge',
      'windows',
      { window: { outerWidth: 974, screenX: 953, screenY: 0 } },
    ],
    [
      'window_position',
      'a window over the edges that is not maximised',
      'windows',
      { window: { outerWidth: 1400 } },
    ],
    [
      'window_position',
      'a frame wider than any',
      'windows',
      { window: { outerWidth: 1938, screenX: -9, screenY: -9 } },
    ],
    [
      'window_position',
      'a Mac window with the frame of a Windows one',
      'macos',
      { window: { outerWidth: 1936, screenX: -8, screenY: -8 } },
    ],
    ['window_position', 'a Mac window below the menu bar', 'macos', { window: { screenY: 25 } }],
    ['window_position', 'a window without a size', 'windows', { window: { outerHeight: 0 } }],
    [
      'graphics_card',
      'the card name of the strict privacy mode',
      'windows',
      { gpu: { vendor: 'Mozilla', renderer: 'Mozilla' } },
    ],
    ['graphics_card', 'a card of another system', 'macos', { gpu: { renderer: NVIDIA } }],
    [
      'graphics_card',
      'a software renderer',
      'windows',
      {
        gpu: {
          renderer: 'ANGLE (Microsoft, Microsoft Basic Render Driver Direct3D11 vs_5_0 ps_5_0)',
        },
      },
    ],
    [
      'card_and_processors',
      'a card with more threads than were sold with it',
      'windows',
      { gpu: { renderer: 'ANGLE (Intel, Intel(R) HD Graphics Direct3D11 vs_4_0 ps_4_0)' } },
    ],
    [
      'card_and_screen',
      'an old card on a screen it cannot drive',
      'windows',
      {
        screen: { width: 3440, height: 1440 },
        window: { outerWidth: 3456, outerHeight: 1408 },
        gpu: { renderer: OLD_NVIDIA },
      },
    ],
  ])('refuse as %s %s', (name, _what, os, change) => {
    expect(refusals(os, change)).toEqual([name]);
  });

  it('refuse the WebGL values Firefox 146 has and 156 does not', () => {
    const context = (prefix: string, extensions: string[], range: number[], buffers = 8) => ({
      [`${prefix}:supportedExtensions`]: extensions,
      [`${prefix}:parameters`]: { 33902: range, 34852: buffers },
    });
    const one = (
      ...of: Parameters<typeof context> extends [string, ...infer Rest] ? Rest : never
    ) => context('webGl', ...of);
    const two = (
      ...of: Parameters<typeof context> extends [string, ...infer Rest] ? Rest : never
    ) => context('webGl2', ...of);
    const clamp = ['EXT_depth_clamp', 'OES_texture_float'];
    const check = (os: ClaimedOs, config: CamoufoxConfig) =>
      refusedBy(CONFIG_CHECKS, config, { os, major: 156 });
    const good = { ...one(clamp, [1, 1]), ...two(clamp, [1, 1]) };
    expect(check('windows', good)).toEqual([]);
    // A card without WebGL 2 is a card.
    expect(check('windows', one(clamp, [1, 1]))).toEqual([]);
    expect(check('macos', one(['OES_texture_float'], [1, 1]))).toEqual([]);
    expect(check('windows', { ...good, ...two(['OES_texture_float'], [1, 1]) })).toEqual([
      'webgl_extensions',
    ]);
    expect(check('macos', one(['WEBGL_compressed_texture_pvrtc'], [1, 1]))).toEqual([
      'webgl_extensions',
    ]);
    expect(check('macos', one([], [1, 1]))).toEqual(['webgl_extensions']);
    expect(check('windows', { ...good, ...one(clamp, [1, 10]) })).toEqual(['webgl_parameters']);
    expect(check('windows', { ...good, ...two(clamp, [1, 1], 16) })).toEqual(['webgl_parameters']);
  });

  it('read a record only when it is whole', () => {
    const record = structuredClone(WINDOWS) as unknown as Record<string, Record<string, unknown>>;
    expect(recordedDevice({ ...record, battery: null })).toEqual(WINDOWS);
    expect(recordedDevice({ ...record, gpu: null })).toBeNull();
    expect(recordedDevice({ ...record, gpu: { vendor: 'x' } })).toBeNull();
    expect(
      recordedDevice({ ...record, screen: { ...record['screen'], width: '1920' } }),
    ).toBeNull();
    expect(
      recordedDevice({ ...record, navigator: { ...record['navigator'], oscpu: '' } }),
    ).toBeNull();
  });

  it('write the version of a recorded User-Agent new and nothing else', () => {
    expect(currentUserAgent(WINDOWS.navigator.userAgent, 156)).toBe(
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:156.0) Gecko/20100101 Firefox/156.0',
    );
    expect(currentUserAgent('Mozilla/5.0 Safari/605.1.15', 156)).toBeNull();
  });
});

describe('the families of a persona', () => {
  it('leave out what the build does not show, unless its family brings it', () => {
    expect(shownFamilies(['Arial', 'GB18030 Bitmap', 'MuktaMahee Regular'])).toEqual(['Arial']);
    expect(
      shownFamilies(['MuktaMahee Regular', 'Mukta Mahee', 'Noto Sans Canadian Aboriginal Regular']),
    ).toEqual(['MuktaMahee Regular', 'Mukta Mahee']);
  });
});

describe('the screens it has', () => {
  it("are Kage's own table for this generator", async () => {
    const source = await read('crates/kage-core/src/persona/screen.rs');
    const table = (name: string) => {
      const body = new RegExp(`const ${name}: &\\[ScreenClass\\] = &\\[([^\\]]*)\\]`).exec(
        source,
      )?.[1];
      expect(body, name).toBeDefined();
      return [...(body ?? '').matchAll(/class\((\d+), (\d+), \d+\)/g)].map(([, width, height]) => ({
        width: Number(width),
        height: Number(height),
      }));
    };
    expect(OFFICIAL_SCREENS.windows).toEqual(table('OFFICIAL_WINDOWS'));
    // Kage has the first generator make macOS personas, and refuses Linux ones.
    expect(OFFICIAL_SCREENS.macos).toEqual([]);
    expect(OFFICIAL_SCREENS.linux).toEqual([]);
  });
});

describe('the pins', () => {
  it('are one: the launcher, the build, the model and the image', async () => {
    const pin = JSON.parse(
      await readFile(path.join(packageDir, 'dist/data-files/browser-pin.json'), 'utf8'),
    ) as { tag: string };
    expect(pin.tag).toBe(`v${CAMOUFOX_VERSION}-${CAMOUFOX_RELEASE}`);

    const generator = await readFile(
      path.join(path.dirname(require.resolve('fpgen-js')), 'pin.js'),
      'utf8',
    );
    for (const value of [
      FPGEN_MODEL_TAG,
      FPGEN_MODEL_SHA256,
      ...Object.values(FPGEN_MODEL_FILES),
    ]) {
      expect(generator).toContain(`"${value}"`);
    }
    const dockerfile = await read('deploy/docker/sidecar.Dockerfile');
    expect(dockerfile).toContain(`ARG FPGEN_MODEL_TAG=${FPGEN_MODEL_TAG}\n`);
    expect(dockerfile).toContain(`ARG FPGEN_MODEL_SHA256=${FPGEN_MODEL_SHA256}\n`);
  });

  it('leave the launcher without its HTTP client, its installer and its own launch', async () => {
    const fromPackage = createRequire(path.join(packageDir, 'dist/index.js'));
    for (const name of [
      'impit',
      'adm-zip',
      'cli-progress',
      'commander',
      'maxmind',
      'pretty-bytes',
      'ua-parser-js',
    ]) {
      expect(() => fromPackage.resolve(name), name).toThrow(/Cannot find/);
    }
    for (const module of ['pkgman.js', 'utils.js', 'index.js']) {
      await expect(import(path.join(packageDir, 'dist', module)), module).rejects.toThrow();
    }
    // Nothing of either package runs when it is installed.
    for (const dir of [packageDir, path.join(path.dirname(require.resolve('fpgen-js')), '..')]) {
      const { scripts = {} } = JSON.parse(
        await readFile(path.join(dir, 'package.json'), 'utf8'),
      ) as {
        scripts?: Record<string, string>;
      };
      expect(Object.keys(scripts).filter((name) => name.includes('install'))).toEqual([]);
    }
  });
});

describe('the model on disk', () => {
  let dir: string;
  beforeAll(async () => {
    dir = await mkdtemp(path.join(tmpdir(), 'kage-model-'));
  });
  afterAll(() => rm(dir, { recursive: true, force: true }));

  const options = {
    personasDir: '/nowhere',
    allowCrossOsClaims: false,
    gl: 'llvmpipe',
    selftestPages: [],
    log: silentLog,
  } as const;

  /** An engine that looks for its model at a place of the test. */
  async function engineWith(modelDir: string, personaGenerator?: 'camoufox') {
    const before = process.env['SIDECAR_FPGEN_MODEL_DIR'];
    process.env['SIDECAR_FPGEN_MODEL_DIR'] = modelDir;
    try {
      return await createEngine(
        personaGenerator === undefined ? options : { ...options, personaGenerator },
      );
    } finally {
      if (before === undefined) {
        delete process.env['SIDECAR_FPGEN_MODEL_DIR'];
      } else {
        process.env['SIDECAR_FPGEN_MODEL_DIR'] = before;
      }
    }
  }

  it('is missed when the engine starts with the generator set, and by nobody else', async () => {
    const nowhere = path.join(dir, 'nowhere');
    await expect(engineWith(nowhere, 'camoufox')).rejects.toMatchObject({
      code: 'browser_launch_failed',
      message: expect.stringContaining(nowhere) as string,
    });
    const engine = await engineWith(nowhere);
    const request: GeneratePersonaRequest = {
      seed: '5f1c0e9a7b3d2468ace013579bdf02468ace13579bdf0246813579bdf02468ac',
      claimed_os: 'windows',
      languages: ['de-DE', 'de'],
      generator: 'camoufox-js',
      screen: { min_width: 1920, max_width: 1920, min_height: 1080, max_height: 1080 },
    };
    const { summary } = await engine.generatePersona(request);
    expect(summary.generator).toMatch(/^camoufox-js@/);
    // Asked for by name it is an error, never the other generator.
    await expect(
      engine.generatePersona({ ...request, generator: 'camoufox' }),
    ).rejects.toMatchObject({ code: 'browser_launch_failed' });
    await engine.close();
  });

  it('is refused when it is another, or was changed', async () => {
    const changed = path.join(dir, 'changed');
    await mkdir(changed);
    await writeFile(path.join(changed, FPGEN_MODEL_STAMP), `${'0'.repeat(64)}\n`);
    await expect(verifyFpgenModel(changed)).rejects.toThrow(/of the archive 0{64}/);
    await writeFile(path.join(changed, FPGEN_MODEL_STAMP), `${FPGEN_MODEL_SHA256}\n`);
    await expect(verifyFpgenModel(changed)).rejects.toThrow(
      /fingerprint-network\.json\.zst cannot be read/,
    );
    await writeFile(path.join(changed, 'fingerprint-network.json.zst'), 'not the network');
    await expect(verifyFpgenModel(changed)).rejects.toThrow(
      /fingerprint-network\.json\.zst is [0-9a-f]{64}, not the pinned/,
    );
  });
});
