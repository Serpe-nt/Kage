import { createHash } from 'node:crypto';
import { mkdtemp, mkdir, readFile, rm, stat, symlink, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { deflateRawSync } from 'node:zlib';

import type { ClaimedOs, OpenContextRequest } from '@kage/contract';
import {
  EngineError,
  FingerprintDocumentSchema,
  MESSAGE_LIMITS,
  SeededRandom,
  WindowFocus,
  checkBodies,
  silentLog,
  type FingerprintDocument,
} from '@kage/engine-core';
import { firefox } from 'playwright-core';
import { beforeAll, describe, expect, it, vi } from 'vitest';

import { driverResponses } from './engine.js';
import {
  CAMOUFOX_OMNI_SHA256,
  CAMOUFOX_RELEASE,
  CAMOUFOX_VERSION,
  FirefoxEngine,
  NEVER_APPLIED,
  OSCPU,
  basePreferences,
  cardFits,
  classifyNavigationError,
  configEnvironment,
  cpuListOf,
  detectHost,
  drawWebgl,
  fittingCards,
  firefoxUiLocale,
  firefoxUserAgentOf,
  joinedHeaders,
  generateFingerprint,
  generatedOf,
  generatorId,
  keepBeforeUpgrade,
  keptProfileDir,
  knowsProcessors,
  launchPlan,
  launcherVersion,
  localeConfig,
  parseLocales,
  parseProperties,
  parseRemovedProperties,
  personaFontconfig,
  plausibleRenderer,
  matchProfileToBuild,
  preferenceEnvironment,
  profileMajor,
  profilePaths,
  readArchiveEntry,
  shownTouch,
  shownWindow,
  upgradeFingerprint,
  validateConfig,
  webgpuPreferences,
  type CamoufoxConfig,
  type HostFacts,
} from './index.js';
import { isTooLarge, pictureOf } from './picture-size.js';

const require = createRequire(import.meta.url);

function installedVersion(packageName: string): string {
  const manifest = require(`${packageName}/package.json`) as { version: string };
  return manifest.version;
}

const SEED = '5f1c0e9a7b3d2468ace013579bdf02468ace13579bdf0246813579bdf02468ac';
const OTHER_SEED = '0b6d1f4e8a2c5397b1d3f5a7c9e0b2d4f6a8c0e2b4d6f8a1c3e5a7c9e1b3d5f7';
const LANGUAGES = ['de-DE', 'de'];
const SYSTEMS: ClaimedOs[] = ['windows', 'macos', 'linux'];

let host: HostFacts;
const generate = (os: ClaimedOs, seed = SEED) =>
  generateFingerprint({ seed, claimed_os: os, languages: LANGUAGES }, host);
const request = (document: FingerprintDocument, change: Partial<OpenContextRequest> = {}) =>
  ({
    persona_id: '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e',
    fingerprint: document,
    proxy: { server: 'http://203.0.113.10:6540', username: 'u', password: 'p' },
    locale: 'de-DE',
    languages: ['de-DE', 'de', 'en'],
    timezone: 'Europe/Berlin',
    geolocation: { latitude: 52.52, longitude: 13.405, accuracy_m: 35 },
    screen: document.native.screen,
    profile_dir: 'personas/p1',
    ...change,
  }) satisfies OpenContextRequest;

/** Whether a file or directory exists. */
const exists = (file: string) =>
  stat(file).then(
    () => true,
    () => false,
  );

/** Whether the process has loaded ua-parser-js, by whatever way. */
const uaParserLoaded = () =>
  Object.keys(require.cache).some((file) => file.includes('ua-parser-js'));

beforeAll(async () => {
  host = await detectHost();
});

describe('engine-firefox pins (fingerprint-critical, see docs/versions.md)', () => {
  it('resolves camoufox-js at its exact pin', () => {
    expect(installedVersion('camoufox-js')).toBe('0.12.1');
    expect(launcherVersion()).toBe('0.12.1');
  });

  it('resolves a playwright-core below 1.63.0, as camoufox-js requires', () => {
    const version = installedVersion('playwright-core');
    const [major, minor] = version.split('.').map(Number);

    expect(major).toBe(1);
    expect(minor).toBeLessThan(63);
    expect(version).toBe('1.62.1');
  });

  it('cannot resolve the Chromium engine dependencies: nothing is hoisted', () => {
    expect(() => require.resolve('patchright/package.json')).toThrow();
    expect(() => require.resolve('patchright-core/package.json')).toThrow();
  });

  it('runs the pinned Camoufox build and no other', async () => {
    expect([host.version, host.release]).toEqual([CAMOUFOX_VERSION, CAMOUFOX_RELEASE]);
    expect([CAMOUFOX_VERSION, CAMOUFOX_RELEASE]).toEqual(['156.0.1', 'beta.39']);
    expect(host.properties.get('navigator.userAgent')).toBe('str');
    expect(host.properties.size).toBeGreaterThan(100);
    // The image and the setup script fetch the build the engine names.
    const dockerfile = await readFile(
      new URL('../../../../deploy/docker/sidecar.Dockerfile', import.meta.url),
      'utf8',
    );
    expect(/^ARG CAMOUFOX_VERSION=(.+)$/m.exec(dockerfile)?.[1]).toBe(CAMOUFOX_VERSION);
    expect(/^ARG CAMOUFOX_RELEASE=(.+)$/m.exec(dockerfile)?.[1]).toBe(CAMOUFOX_RELEASE);
    expect(/^ARG CAMOUFOX_SHA256=(.+)$/m.exec(dockerfile)?.[1]).toMatch(/^[0-9a-f]{64}$/);

    const empty = await mkdtemp(path.join(tmpdir(), 'kage-nocamoufox-'));
    await expect(detectHost(empty)).rejects.toMatchObject({ code: 'browser_launch_failed' });
    // Another build, even another one of the same Firefox, is refused: the
    // launcher's own download installs exactly such a build.
    await writeFile(
      path.join(empty, 'version.json'),
      JSON.stringify({ version: '156.0.1', release: 'beta.38' }),
    );
    const refused: unknown = await detectHost(empty).catch((error: unknown) => error);
    expect(refused).toBeInstanceOf(EngineError);
    expect((refused as EngineError).message).toContain('156.0.1-beta.38');
    await writeFile(path.join(empty, 'version.json'), 'not json');
    await expect(detectHost(empty)).rejects.toMatchObject({ code: 'browser_launch_failed' });
  });

  it("runs that build's own archive of its scripts with Kage's changes of the driver and no other (ADR 0021)", async () => {
    expect(host.omniSha256).toBe(CAMOUFOX_OMNI_SHA256);
    // The image and the setup script change the archive to the checksum the engine asks for.
    const dockerfile = await readFile(
      new URL('../../../../deploy/docker/sidecar.Dockerfile', import.meta.url),
      'utf8',
    );
    expect(/^ARG CAMOUFOX_OMNI_PATCHED_SHA256=(.+)$/m.exec(dockerfile)?.[1]).toBe(
      CAMOUFOX_OMNI_SHA256,
    );
    const release = /^ARG CAMOUFOX_OMNI_SHA256=(.+)$/m.exec(dockerfile)?.[1];
    expect(release).toMatch(/^[0-9a-f]{64}$/);
    expect(release).not.toBe(CAMOUFOX_OMNI_SHA256);
    // The pinned build with anything else in its archive: the driver inside
    // could grant user activation again, or show itself to a page.
    const changed = await mkdtemp(path.join(tmpdir(), 'kage-changed-'));
    await writeFile(
      path.join(changed, 'version.json'),
      JSON.stringify({ version: CAMOUFOX_VERSION, release: CAMOUFOX_RELEASE }),
    );
    const missing: unknown = await detectHost(changed).catch((error: unknown) => error);
    expect(missing).toMatchObject({ code: 'browser_launch_failed' });
    expect((missing as EngineError).message).toContain('omni.ja cannot be read');
    await writeFile(path.join(changed, 'omni.ja'), 'the archive of a release');
    const refused: unknown = await detectHost(changed).catch((error: unknown) => error);
    expect(refused).toMatchObject({ code: 'browser_launch_failed' });
    expect((refused as EngineError).message).toContain("is not the pinned build's");
    // What the archive is, so that a log line says which one somebody installed.
    expect((refused as EngineError).message).toContain(
      '96d5c9f90ccaf996e7b1ccc75831cfdeca1e6cb11586709bbc3407387e467116',
    );
    expect((refused as EngineError).message).toContain('just setup-camoufox');
  });

  it('never meets the display that gives a window the whole screen without the driver’s statement that keeps it', async () => {
    // The display does so for every engine (engine-core `x11/desktop.ts`).
    // Read from the build itself: the pins alone could go back with it.
    const omni = await readFile(path.join(host.installDir, 'omni.ja'));
    const driver = readArchiveEntry(omni, 'modules/juggler/TargetRegistry.js')?.toString() ?? '';
    expect(driver).toMatch(/domWindow\.resizeBy = .*domWindow\.fullScreen \|\|/);
  });

  it('knows which keys the build no longer reads and which languages it ships', () => {
    // Declared with "removed" so that older documents still validate.
    for (const key of [
      'canvas:seed',
      'canvas:aaOffset',
      'canvas:aaCapOffset',
      'fonts:spacing_seed',
      'disableTheming',
      'webGl:contextAttributes',
      'webGl2:contextAttributes',
      'navigator.product',
      'navigator.appCodeName',
      'navigator.appName',
    ]) {
      expect(host.removedProperties.has(key), key).toBe(true);
      expect(host.properties.has(key), key).toBe(true);
    }
    expect(host.removedProperties.has('navigator.userAgent')).toBe(false);
    expect(host.removedProperties.has('audio:seed')).toBe(false);
    // The build carries Firefox's language packs (152 had en-US only).
    for (const locale of ['en-US', 'de', 'fr', 'it', 'en-GB', 'es-ES', 'pt-BR', 'zh-CN']) {
      expect(host.locales, locale).toContain(locale);
    }
    expect(
      parseRemovedProperties(
        '[{"property":"a","type":"str"},{"property":"b","type":"bool","removed":"156.0.1-beta.32"},{"x":1}]',
      ),
    ).toEqual(new Set(['b']));
    expect(parseLocales('en-US,de, fr\n')).toEqual(['en-US', 'de', 'fr']);
  });

  it('reads a file out of a zip archive, stored or deflated', () => {
    // A zip of two entries made by hand: "a.txt" stored, "b.txt" deflated.
    const entry = (name: string, data: Buffer, method: number, offset: number) => {
      const body = method === 8 ? deflateRawSync(data) : data;
      const local = Buffer.alloc(30 + name.length);
      local.writeUInt32LE(0x04034b50, 0);
      local.writeUInt16LE(method, 8);
      local.writeUInt32LE(body.length, 18);
      local.writeUInt32LE(data.length, 22);
      local.writeUInt16LE(name.length, 26);
      local.write(name, 30);
      const central = Buffer.alloc(46 + name.length);
      central.writeUInt32LE(0x02014b50, 0);
      central.writeUInt16LE(method, 10);
      central.writeUInt32LE(body.length, 20);
      central.writeUInt32LE(data.length, 24);
      central.writeUInt16LE(name.length, 28);
      central.writeUInt32LE(offset, 42);
      central.write(name, 46);
      return { local: Buffer.concat([local, body]), central };
    };
    const a = entry('a.txt', Buffer.from('stored text'), 0, 0);
    const b = entry('b.txt', Buffer.from('deflated text '.repeat(20)), 8, a.local.length);
    const directory = Buffer.concat([a.central, b.central]);
    const end = Buffer.alloc(22);
    end.writeUInt32LE(0x06054b50, 0);
    end.writeUInt16LE(2, 10);
    end.writeUInt32LE(directory.length, 12);
    end.writeUInt32LE(a.local.length + b.local.length, 16);
    const zip = Buffer.concat([a.local, b.local, directory, end]);
    expect(readArchiveEntry(zip, 'a.txt')?.toString()).toBe('stored text');
    expect(readArchiveEntry(zip, 'b.txt')?.toString()).toBe('deflated text '.repeat(20));
    expect(readArchiveEntry(zip, 'c.txt')).toBeNull();
    expect(() => readArchiveEntry(Buffer.from('no zip at all'), 'a.txt')).toThrow(/no end/);
  });
});

describe('ua-parser-js (ADR 0008)', () => {
  // Order matters in this block: the first test must run before anything
  // has imported the launcher's entry point.
  it('is never loaded by anything the engine does, for any claimed system', () => {
    for (const os of SYSTEMS) {
      const document = generate(os);
      const plan = launchPlan(document, request(document), host, '/tmp/page.pdf');
      expect(plan.config['navigator.userAgent']).toBe(document.user_agent);
    }
    expect(uaParserLoaded()).toBe(false);
  });

  it('is the MIT line, which the launcher reads a macOS User-Agent wrong with', async () => {
    // The launcher's entry point is what loads the package. Kage never
    // imports it; this test does, to pin what would go wrong if it did.
    await import('camoufox-js');
    expect(uaParserLoaded()).toBe(true);
    const fromLauncher = createRequire(require.resolve('camoufox-js'));
    const manifest = fromLauncher('ua-parser-js/package.json') as {
      version: string;
      license: string;
    };
    expect(manifest.version).toBe('1.0.41');
    expect(manifest.license).toBe('MIT');
    const { UAParser } = fromLauncher('ua-parser-js') as {
      UAParser: new (userAgent: string) => { getOS(): { name?: string } };
    };
    // `launchOptions` asks whether this name starts with "macOS". With the
    // 1.x line it does not, so the launcher would take a macOS persona for
    // a Linux one. The engine names the claimed system itself.
    expect(new UAParser(generate('macos').user_agent).getOS().name).toBe('Mac OS');
    expect(new UAParser(generate('windows').user_agent).getOS().name).toBe('Windows');
  });
});

describe('generateFingerprint', () => {
  it('gives the same document for the same seed, byte for byte, and another for another', () => {
    const first = generate('windows');
    expect(JSON.stringify(generate('windows'))).toBe(JSON.stringify(first));
    expect(FingerprintDocumentSchema.parse(first)).toEqual(first);
    const other = generate('windows', OTHER_SEED);
    expect(JSON.stringify(other.generated)).not.toBe(JSON.stringify(first.generated));
  });

  it('draws a pinned seed to pinned values, so that a bump of the launcher or its data is seen', () => {
    const document = generate('windows');
    expect(document).toMatchObject({
      schema: 1,
      engine: 'firefox',
      generator: 'camoufox-js@0.12.1+camoufox-156.0.1-beta.39',
      seed: SEED,
      claimed_os: 'windows',
      browser_version: '156.0.1',
      user_agent:
        'Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:156.0) Gecko/20100101 Firefox/156.0',
      platform: 'Win32',
      languages: LANGUAGES,
      native: {
        screen: { width: 1600, height: 900, dpr: 1, color_depth: 24 },
        hardware_concurrency: 16,
      },
      host_bound: ['webgl_rendering', 'text_rendering'],
    });
    expect(generatorId(host)).toBe(document.generator);
    const { config, webgl2 } = generatedOf(document);
    expect(config).toMatchObject({
      'navigator.oscpu': 'Windows NT 10.0; Win64; x64',
      'webGl:renderer':
        'ANGLE (NVIDIA, NVIDIA GeForce GTX 480 Direct3D11 vs_5_0 ps_5_0), or similar',
      'fonts:spacing_seed': 3_482_387_260,
      'audio:seed': 3_024_434_807,
      'canvas:seed': 104_999_401,
      'canvas:aaOffset': 6,
      'canvas:aaCapOffset': true,
      disableTheming: true,
      'window.outerWidth': 1616,
      'window.outerHeight': 916,
      'mediaDevices:enabled': true,
      'mediaDevices:micros': 1,
      'mediaDevices:webcams': 1,
      'AudioContext:sampleRate': 48_000,
      'AudioContext:maxChannelCount': 2,
    });
    expect(webgl2).toBe(true);
  });

  it('never draws a graphics card of another system, or a renderer that is a program', () => {
    // What the launcher's table offers and a persona must not get.
    const direct3d = 'ANGLE (NVIDIA, NVIDIA GeForce GTX 980 Direct3D11 vs_5_0 ps_5_0), or similar';
    expect(plausibleRenderer('windows', direct3d)).toBe(true);
    expect(plausibleRenderer('macos', direct3d)).toBe(false);
    expect(plausibleRenderer('linux', direct3d)).toBe(false);
    expect(plausibleRenderer('macos', 'Apple M1, or similar')).toBe(true);
    expect(plausibleRenderer('windows', 'Apple M1, or similar')).toBe(false);
    // A card's name says nothing about the system.
    expect(plausibleRenderer('macos', 'Intel(R) HD Graphics 400, or similar')).toBe(true);
    expect(plausibleRenderer('linux', 'NVIDIA GeForce GTX 980, or similar')).toBe(true);
    for (const software of [
      'ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero) (0x0000C0DE)), SwiftShader driver)',
      'llvmpipe (LLVM 15.0.7, 256 bits)',
      'ANGLE (Microsoft, Microsoft Basic Render Driver Direct3D11 vs_5_0 ps_5_0)',
    ]) {
      for (const os of SYSTEMS) {
        expect(plausibleRenderer(os, software), `${os}: ${software}`).toBe(false);
      }
    }
    // The table has such rows for macOS (0.85 % of the draws) and Windows
    // (0.27 %): four hundred draws would meet them.
    for (const os of SYSTEMS) {
      const drawn = new Set<string>();
      for (let index = 0; index < 400; index += 1) {
        const { config } = drawWebgl(os, 8, new SeededRandom(SEED, `webgl ${index}`));
        const renderer = config['webGl:renderer'];
        expect(typeof renderer).toBe('string');
        drawn.add(renderer as string);
      }
      expect(drawn.size).toBeGreaterThan(2);
      for (const renderer of drawn) {
        expect(plausibleRenderer(os, renderer), `${os}: ${renderer}`).toBe(true);
      }
    }
  });

  it('draws only cards that fit, for every pair the launcher can give (F303)', () => {
    // The launcher's own data, whole: the processors its generator may give a system.
    const fromLauncher = createRequire(require.resolve('camoufox-js'));
    const { FingerprintGenerator } = fromLauncher('fingerprint-generator') as {
      FingerprintGenerator: new (options: object) => {
        fingerprintGeneratorNetwork: {
          nodesByName: {
            hardwareConcurrency: {
              nodeDefinition: {
                conditionalProbabilities: { deeper: Record<string, Record<string, number>> };
              };
            };
          };
        };
      };
    };
    const { deeper } = new FingerprintGenerator({ browsers: ['firefox'] })
      .fingerprintGeneratorNetwork.nodesByName.hardwareConcurrency.nodeDefinition
      .conditionalProbabilities;
    const counts = (userAgents: RegExp) =>
      [
        ...new Set(
          Object.entries(deeper)
            .filter(([userAgent]) => userAgents.test(userAgent))
            .flatMap(([, given]) => Object.keys(given))
            .map((value) => Number(value.replace('*STRINGIFIED*', ''))),
        ),
      ].sort((a, b) => a - b);

    // Per system the launcher's processor counts, and the cards that were
    // sold with some of them only. A launcher with other counts needs its
    // cards looked at, with a source.
    const systems: {
      os: ClaimedOs;
      userAgents: RegExp;
      processors: number[];
      sold: Map<string, number[]>;
    }[] = [
      {
        os: 'windows',
        userAgents: /Windows.*Firefox\//,
        processors: [2, 8, 12, 16, 24, 32],
        sold: new Map([
          ['ANGLE (Intel, Intel 945GM Direct3D11 vs_4_0 ps_4_0)', [2]],
          ['ANGLE (Intel, Intel(R) HD Graphics Direct3D11 vs_4_0 ps_4_0)', [2]],
          ['ANGLE (Intel, Intel(R) HD Graphics Direct3D11 vs_4_1 ps_4_1)', [2, 8]],
          ['ANGLE (Intel, Intel(R) HD Graphics Direct3D11 vs_4_1 ps_4_1), or similar', [2, 8]],
        ]),
      },
      {
        os: 'macos',
        userAgents: /Macintosh.*Firefox\//,
        processors: [8, 10, 12, 14, 16],
        sold: new Map([
          ['Intel(R) HD Graphics 400, or similar', [8, 12, 16]],
          ['Intel(R) HD Graphics, or similar', [8]],
        ]),
      },
      {
        os: 'linux',
        userAgents: /Linux.*Firefox\//,
        processors: [2, 4, 8, 12, 16],
        sold: new Map(),
      },
    ];
    for (const { os, userAgents, processors: launcher, sold } of systems) {
      expect(counts(userAgents), os).toEqual(launcher);
      // One processor goes with every card of each system's table: it is
      // below every limit, and no Mac Kage knows has it.
      const all = fittingCards(os, 1);
      expect(all.map((card) => card.renderer)).toEqual(expect.arrayContaining([...sold.keys()]));
      for (const processors of launcher) {
        const name = `${os}, ${processors} processors`;
        expect(knowsProcessors(os, processors), name).toBe(true);
        const cards = fittingCards(os, processors);
        // Exactly those that fit, with the launcher's own weights.
        expect(cards, name).toEqual(
          all.filter((card) => sold.get(card.renderer)?.includes(processors) ?? true),
        );
        // And each is drawn in the middle of its share of what fits.
        const total = cards.reduce((sum, card) => sum + card.weight, 0);
        let before = 0;
        for (const card of cards) {
          const middle = (before + card.weight / 2) / total;
          const { config } = drawWebgl(os, processors, {
            next: () => middle,
          } as unknown as SeededRandom);
          expect(config['webGl:renderer'], name).toBe(card.renderer);
          before += card.weight;
        }
      }
    }
    // Reads the generator's data, and the launcher's table once a draw.
  }, 60_000);

  it('holds old Intel graphics to the most threads sold with them (F303)', () => {
    // The limits themselves: the launcher's counts leave gaps around them.
    for (const [model, most] of [
      ['vs_4_0 ps_4_0', 4],
      ['vs_4_1 ps_4_1', 8],
    ] as const) {
      const card = `ANGLE (Intel, Intel(R) HD Graphics Direct3D11 ${model})`;
      expect(cardFits('windows', card, most), model).toBe(true);
      expect(cardFits('windows', card, most + 1), model).toBe(false);
    }
  });

  it('gives a persona a card that fits its own processors (F303)', () => {
    for (const os of ['windows', 'macos'] as const) {
      const counts = new Set<number>();
      for (let n = 0; n < 300; n += 1) {
        const document = generate(os, seedOf(n));
        const renderer = generatedOf(document).config['webGl:renderer'] as string;
        const processors = document.native.hardware_concurrency;
        counts.add(processors);
        expect(cardFits(os, renderer, processors), `${n}: ${renderer}, ${processors}`).toBe(true);
      }
      expect(counts.size, os).toBeGreaterThan(3);
    }
    // Hundreds of fingerprints take a few seconds.
  }, 60_000);

  it('describes each system it may claim in every value that names one', () => {
    const marks: Record<ClaimedOs, [RegExp, string, RegExp, string]> = {
      windows: [/\(Windows NT 10\.0; Win64; x64; rv:156\.0\)/, 'Win32', /Direct3D/, 'Segoe UI'],
      macos: [
        /\(Macintosh; Intel Mac OS X [\d.]+; rv:156\.0\)/,
        'MacIntel',
        /Apple|Intel|AMD/,
        'Helvetica Neue',
      ],
      linux: [/\(X11; Linux x86_64; rv:156\.0\)/, 'Linux x86_64', /.+/, 'Arimo'],
    };
    for (const os of SYSTEMS) {
      const document = generate(os);
      const { config } = generatedOf(document);
      const [userAgent, platform, renderer, font] = marks[os];
      expect(document.user_agent).toMatch(userAgent);
      expect(document.platform).toBe(platform);
      expect(config['webGl:renderer']).toMatch(renderer);
      expect(config['fonts']).toContain(font);
      expect(config['navigator.hardwareConcurrency']).toBe(document.native.hardware_concurrency);
      expect(config['screen.width']).toBe(document.native.screen.width);
      // What an open request supplies, and what must stay the real window's, is not in the document.
      for (const key of [
        'timezone',
        'locale:language',
        'geolocation:latitude',
        'window.innerWidth',
        'window.history.length',
        'humanize',
      ]) {
        expect(config, key).not.toHaveProperty([key]);
      }
      expect(() => {
        validateConfig(config, host.properties);
      }).not.toThrow();
    }
  });

  it('keeps the screen inside the bounds, and says so when nothing fits or the major is another', () => {
    const bounded = generateFingerprint(
      {
        seed: SEED,
        claimed_os: 'windows',
        languages: LANGUAGES,
        screen: { min_width: 1900, max_width: 1920, min_height: 1000, max_height: 1100 },
      },
      host,
    );
    expect(bounded.native.screen).toMatchObject({ width: 1920, height: 1080 });
    for (const seed of [SEED, OTHER_SEED, 'a'.repeat(64), '7'.repeat(64)]) {
      const { screen } = generate('macos', seed).native;
      expect(screen.width).toBeGreaterThanOrEqual(1280);
      expect(screen.width).toBeLessThanOrEqual(1920);
      expect(screen.height).toBeLessThanOrEqual(1200);
    }
    expect(() =>
      generateFingerprint(
        {
          seed: SEED,
          claimed_os: 'windows',
          languages: LANGUAGES,
          screen: { min_width: 7000, max_width: 7001 },
        },
        host,
      ),
    ).toThrow(expect.objectContaining({ code: 'invalid_request' }) as Error);
    expect(() =>
      generateFingerprint(
        { seed: SEED, claimed_os: 'windows', languages: LANGUAGES, browser_major: 151 },
        host,
      ),
    ).toThrow(expect.objectContaining({ code: 'browser_major_mismatch' }) as Error);
    expect(() =>
      generateFingerprint(
        { seed: SEED, claimed_os: 'windows', languages: LANGUAGES },
        { ...host, version: 'x' },
      ),
    ).toThrow(expect.objectContaining({ code: 'internal' }) as Error);
  });

  it('refuses a configuration the build would reject, and a document that is not its own', () => {
    expect(() => {
      validateConfig({ 'no.such.key': 1 }, host.properties);
    }).toThrow(/does not know the key no\.such\.key/);
    expect(() => {
      validateConfig({ 'screen.width': '1920' }, host.properties);
    }).toThrow(/screen\.width must be uint/);
    for (const [key, value] of [
      ['navigator.userAgent', 1],
      ['window.screenX', 1.5],
      ['screen.width', -1],
      ['battery:level', 'full'],
      ['pdfViewerEnabled', 1],
      ['fonts', 'Arial'],
      ['webGl:parameters', []],
    ] as const) {
      expect(() => {
        validateConfig({ [key]: value } as CamoufoxConfig, host.properties);
      }, key).toThrow(EngineError);
    }
    expect(parseProperties('[{"property":"a","type":"str"},{"other":1}]')).toEqual(
      new Map([['a', 'str']]),
    );
    expect(() => parseProperties('{}')).toThrow(TypeError);
    expect(() => generatedOf({ ...generate('windows'), generated: { fingerprint: {} } })).toThrow(
      expect.objectContaining({ code: 'invalid_request' }) as Error,
    );
  });
});

/** Fewest distinct (system, screen, processors) among forty personas of the tables. */
const MIN_PAIRS = 16;

/** The n-th of a series of persona seeds. */
const seedOf = (n: number) => createHash('sha256').update(`persona-${n}`).digest('hex');

// The screen classes Kage draws a Firefox persona's screen from and asks
// for by exact bounds (`crates/kage-core/src/persona/screen.rs`, tables v1).
const SCREEN_CLASSES: Record<'windows' | 'macos', [number, number][]> = {
  windows: [
    [1920, 1080],
    [2560, 1440],
    [1600, 900],
    [3440, 1440],
    [3840, 1080],
  ],
  macos: [
    [2560, 1440],
    [1920, 1080],
    [3440, 1440],
    [2560, 1600],
    [1680, 1050],
  ],
};

describe('what Kage asks the generator for (spec §6.1)', () => {
  it('gives every persona the oscpu of the system it claims, whatever its device record lacks', () => {
    const kind: Record<ClaimedOs, RegExp> = {
      windows: /^Windows NT \d+\.\d+; Win64; x64$/u,
      macos: /^Intel Mac OS X \d+[._]\d+/u,
      linux: /^Linux /u,
    };
    let recordsWithout = 0;
    for (const [os, count] of [
      ['windows', 240],
      ['macos', 40],
      ['linux', 40],
    ] as const) {
      for (let n = 0; n < count; n += 1) {
        const document = generate(os, seedOf(n));
        const { config, fingerprint } = generatedOf(document);
        const recorded = (fingerprint['navigator'] as Record<string, unknown> | undefined)?.[
          'oscpu'
        ];
        if (typeof recorded !== 'string' || recorded === '') {
          recordsWithout += 1;
          // The record is silent: the stock value of the claimed system.
          expect(config['navigator.oscpu'], `${os} ${n}`).toBe(OSCPU[os]);
        }
        expect(config['navigator.oscpu'], `${os} ${n}`).toMatch(kind[os]);
        expect(() => {
          validateConfig(config, host.properties);
        }).not.toThrow();
      }
    }
    // The sample holds device records without the value, or this test
    // would prove nothing.
    expect(recordsWithout).toBeGreaterThan(0);
    for (const os of SYSTEMS) {
      expect(OSCPU[os]).toMatch(kind[os]);
    }
    // Hundreds of fingerprints take a few seconds.
  }, 60_000);

  it('generates every screen class of the tables by exact bounds, on varied hardware', () => {
    const pairs = new Set<string>();
    const processors = new Set<number>();
    let n = 0;
    for (const os of ['windows', 'macos'] as const) {
      for (const [width, height] of SCREEN_CLASSES[os]) {
        for (let repeat = 0; repeat < 4; repeat += 1) {
          n += 1;
          const document = generateFingerprint(
            {
              seed: seedOf(n),
              claimed_os: os,
              languages: LANGUAGES,
              screen: {
                min_width: width,
                max_width: width,
                min_height: height,
                max_height: height,
              },
            },
            host,
          );
          expect(document.native.screen, `${os} ${width}x${height}`).toMatchObject({
            width,
            height,
            dpr: 1,
          });
          const { config } = generatedOf(document);
          expect(config['screen.width']).toBe(width);
          expect(config['screen.height']).toBe(height);
          pairs.add(`${os} ${width}x${height} ${document.native.hardware_concurrency}`);
          processors.add(document.native.hardware_concurrency);
        }
      }
    }
    // Forty personas over ten classes: the processors are the
    // generator's own draw and differ within a class.
    expect(processors.size).toBeGreaterThanOrEqual(3);
    expect(pairs.size).toBeGreaterThanOrEqual(MIN_PAIRS);
  });
});

/** The keys of a configuration that size the window. */
const WINDOW_KEYS = ['window.outerWidth', 'window.outerHeight'];

describe('launchPlan', () => {
  it('is a pure function of the document, the request and the host', () => {
    const document = generate('windows');
    expect(launchPlan(document, request(document), host, '/p/page.pdf')).toEqual(
      launchPlan(
        structuredClone(document),
        structuredClone(request(document)),
        host,
        '/p/page.pdf',
      ),
    );
  });

  it('adds what Kage says about language, time and place, and nothing it looked up', () => {
    const document = generate('windows');
    const plan = launchPlan(document, request(document), host, '/p/page.pdf');
    const {
      'screen.width': _width,
      'screen.height': _height,
      'window.screenX': _x,
      'window.screenY': _y,
      ...recorded
    } = generatedOf(document).config;
    const sent = Object.fromEntries(
      Object.entries(recorded).filter(
        ([key]) => !host.removedProperties.has(key) && !NEVER_APPLIED.includes(key),
      ),
    );
    // The browser reads its display instead: these size its printer, too (F340).
    expect([_width, _height]).toEqual([1600, 900]);
    expect(plan.config).not.toHaveProperty(['screen.width']);
    expect(plan.config).not.toHaveProperty(['screen.height']);
    // Nor is it told where the window is: that is where the display has it.
    expect([typeof _x, typeof _y]).toEqual(['number', 'number']);
    expect(plan.config).not.toHaveProperty(['window.screenX']);
    expect(plan.config).not.toHaveProperty(['window.screenY']);
    expect(plan.config).toMatchObject({
      ...sent,
      // The window alone gets the size the build can show (below).
      'window.outerWidth': 1600,
      'window.outerHeight': 852,
      'locale:language': 'de',
      'locale:region': 'DE',
      'locale:all': 'de-DE, de, en',
      timezone: 'Europe/Berlin',
      'geolocation:latitude': 52.52,
      'geolocation:longitude': 13.405,
      'geolocation:accuracy': 35,
    });
    expect(plan.layout).toBe('de');
    // The display is the screen: no window is wider than it.
    expect(plan.display).toEqual({ width: 1600, height: 900, depth: 24 });
    expect(plan.proxy).toEqual({
      server: 'http://203.0.113.10:6540',
      username: 'u',
      password: 'p',
    });
    expect(plan.cpus.length).toBe(Math.min(16, host.cpus.length));
    expect(cpuListOf(plan)).toMatch(/^\d+([-,]\d+)*$/);
    // The configuration and the preferences reach the browser whole, in
    // chunks it can read.
    const joined = (prefix: string) =>
      Object.entries(plan.configEnv)
        .filter(([name]) => name.startsWith(prefix))
        .sort(([a], [b]) => Number(a.split('_').at(-1)) - Number(b.split('_').at(-1)))
        .map(([, value]) => value)
        .join('');
    expect(JSON.parse(joined('CAMOU_CONFIG_'))).toEqual(plan.config);
    expect(JSON.parse(joined('CAMOU_PREFS_'))).toEqual(plan.preferences);
    expect(Object.keys(configEnvironment({ fonts: ['x'.repeat(70_000)] }))).toEqual([
      'CAMOU_CONFIG_1',
      'CAMOU_CONFIG_2',
      'CAMOU_CONFIG_3',
    ]);
    expect(Object.keys(preferenceEnvironment({ a: 'x'.repeat(40_000) }))).toEqual([
      'CAMOU_PREFS_1',
      'CAMOU_PREFS_2',
    ]);
    expect(preferenceEnvironment({})).toEqual({});

    const nowhere = launchPlan(
      document,
      request(document, { geolocation: null, locale: 'sr-Latn-RS', languages: ['sr-Latn-RS'] }),
      host,
      '/p/page.pdf',
    );
    expect(nowhere.config).not.toHaveProperty(['geolocation:latitude']);
    expect(nowhere.config).toMatchObject({
      'locale:language': 'sr',
      'locale:region': 'RS',
      'locale:script': 'Latn',
    });
    expect(localeConfig(request(document, { locale: 'en-GB' }))).toMatchObject({
      'locale:region': 'GB',
    });
  });

  it('prints on the paper of a new Firefox: Letter on Windows and macOS, by the country on Linux (F340)', () => {
    const paper = (os: ClaimedOs, locale: string) => {
      const document = generate(os);
      const plan = launchPlan(document, request(document, { locale }), host, '/p/page.pdf');
      const printer = 'print.printer_Mozilla_Save_to_PDF';
      expect(plan.preferences).toMatchObject(
        plan.paper === 'letter'
          ? {
              [`${printer}.print_paper_id`]: 'na_letter',
              [`${printer}.print_paper_size_unit`]: 0,
              [`${printer}.print_paper_width`]: '8.5',
              [`${printer}.print_paper_height`]: '11',
              [`${printer}.print_orientation`]: 0,
            }
          : {
              [`${printer}.print_paper_id`]: 'iso_a4',
              [`${printer}.print_paper_size_unit`]: 1,
              [`${printer}.print_paper_width`]: '210',
              [`${printer}.print_paper_height`]: '297',
              [`${printer}.print_orientation`]: 0,
            },
      );
      return plan.paper;
    };
    for (const os of ['windows', 'macos'] as const) {
      expect([paper(os, 'de-DE'), paper(os, 'en-US')]).toEqual(['letter', 'letter']);
    }
    // As the pinned build took it from each system locale (measured).
    for (const locale of ['en-US', 'en-CA', 'fr-CA', 'es-CL', 'es-MX']) {
      expect(paper('linux', locale), locale).toBe('letter');
    }
    for (const locale of ['de-DE', 'en-GB', 'fr-FR', 'es-AR', 'pt-BR', 'pl-PL']) {
      expect(paper('linux', locale), locale).toBe('a4');
    }
  });

  it('sends loopback through the proxy, keeps WebRTC inside it, and prints to a file', () => {
    const document = generate('macos');
    const plan = launchPlan(document, request(document), host, '/home/p/print/page.pdf');
    expect(plan.preferences).toMatchObject({
      'network.proxy.allow_hijacking_localhost': true,
      'media.peerconnection.ice.proxy_only_if_behind_proxy': true,
      'network.http.http3.enable': false,
      'print.always_print_silent': true,
      'print.printer_Mozilla_Save_to_PDF.print_to_filename': '/home/p/print/page.pdf',
      'webgl.enable-webgl2': true,
    });
    expect(basePreferences('/x.pdf')['print_printer']).toBe('Mozilla Save to PDF');
    // Sound waits for the user, as in a Firefox nobody configured; the
    // build ships that default now, and a build that changes it is still
    // answered this way.
    expect(plan.preferences['media.autoplay.default']).toBe(1);
    // Two of the build's choices are back at Firefox's own (the audit).
    expect(plan.preferences).toMatchObject({
      'browser.cache.memory.enable': true,
      'network.http.dictionaries.enable': true,
    });
    // Nothing of the launcher's own input simulation is switched on.
    expect(plan.config).not.toHaveProperty(['humanize']);
    // Firefox runs with the focus its own, so that its input method
    // composes dead keys (the review of #115): the build turns test mode on.
    expect(plan.preferences['focusmanager.testmode']).toBe(false);
    // No start shows the bar that offers the session before (F279).
    expect(plan.preferences['browser.startup.couldRestoreSession.count']).toBe(-1);
  });

  it('takes Command for its shortcuts where the persona has a Mac, and there alone (F529)', () => {
    for (const os of SYSTEMS) {
      const document = generate(os);
      const plan = launchPlan(document, request(document), host, '/p/page.pdf');
      expect([os, plan.preferences['ui.key.accelKey']]).toEqual([
        os,
        os === 'macos' ? 224 : undefined,
      ]);
    }
  });

  it('types on the keyboard the claimed system gives the locale (the review of #115)', () => {
    const layoutOf = (os: 'windows' | 'macos', locale: string) => {
      const document = generate(os);
      return launchPlan(document, request(document, { locale }), host, '/p/page.pdf').layout;
    };
    for (const os of ['windows', 'macos'] as const) {
      // Windows' default for Romanian is the standard layout, for Quebec
      // the Canadian French keyboard, as on Linux; macOS follows Windows.
      expect(layoutOf(os, 'fr-CA')).toBe('ca(fr)');
      expect(layoutOf(os, 'ro-RO')).toBe('ro(std)');
      expect(layoutOf(os, 'de-DE')).toBe('de');
    }
  });

  it('sends only what the build reads of a document, and neither DNT nor GPC', () => {
    for (const os of SYSTEMS) {
      const document = generate(os);
      const { config } = generatedOf(document);
      const plan = launchPlan(document, request(document), host, '/p/page.pdf');
      const dropped = Object.keys(config).filter((key) => !(key in plan.config));
      // The ten keys Camoufox 156 no longer reads, the screen's size, which
      // the display has, the window's place, which it has too, and the two
      // Firefox owns.
      expect(dropped.sort(), os).toEqual(
        [
          'canvas:aaCapOffset',
          'canvas:aaOffset',
          'canvas:seed',
          'disableTheming',
          'fonts:spacing_seed',
          'navigator.appCodeName',
          'navigator.appName',
          'navigator.product',
          'screen.height',
          'screen.width',
          'webGl2:contextAttributes',
          'webGl:contextAttributes',
          'window.screenX',
          'window.screenY',
          ...NEVER_APPLIED.filter((key) => key in config),
        ].sort(),
      );
      for (const key of Object.keys(plan.config)) {
        expect(host.removedProperties.has(key), key).toBe(false);
      }
      // What stays is what was generated, but for the window's size and the
      // count of a touch screen.
      const kept = shownTouch(os, config);
      for (const [key, value] of Object.entries(plan.config)) {
        if (key in config && !WINDOW_KEYS.includes(key)) {
          expect(value, key).toEqual(kept[key]);
        }
      }
    }
    // The generator's records say DNT "1" for every persona; the sample
    // must hold one, or this test proves nothing.
    expect(generatedOf(generate('windows')).config['navigator.doNotTrack']).toBe('1');
  });

  it('puts the window of every persona where the build shows one, and leaves its document alone (F298)', () => {
    let moved = 0;
    let narrowed = 0;
    for (const os of ['windows', 'macos'] as const) {
      for (const [width, height] of SCREEN_CLASSES[os]) {
        for (let n = 0; n < 12; n += 1) {
          const document = generateFingerprint(
            {
              seed: seedOf(n),
              claimed_os: os,
              languages: LANGUAGES,
              screen: {
                min_width: width,
                max_width: width,
                min_height: height,
                max_height: height,
              },
            },
            host,
          );
          const stored = structuredClone(document);
          const { config, display, menuBar, preferences } = launchPlan(
            document,
            request(document),
            host,
            '/p/page.pdf',
          );
          const recorded = generatedOf(document).config;
          const label = `${os} ${width}x${height} ${n}`;
          expect(config, label).not.toHaveProperty(['window.screenX']);
          expect(config, label).not.toHaveProperty(['window.screenY']);
          expect(menuBar, label).toBe(os === 'macos' ? 25 : 0);
          // The driver is told of a menu bar, and of nothing where there is none.
          expect(preferences['kage.menu_bar'], label).toBe(os === 'macos' ? 25 : undefined);
          expect(config['window.outerWidth'], label).toBe(
            Math.min(recorded['window.outerWidth'] as number, width),
          );
          expect(config['window.outerHeight'], label).toBeLessThanOrEqual(height - menuBar);
          // Where a window has the whole width it ends above the taskbar.
          if (config['window.outerWidth'] === width) {
            expect(config['window.outerHeight'], label).toBeLessThan(height - menuBar);
          }
          expect(display, label).toEqual({ width, height, depth: 24 });
          expect(document, label).toEqual(stored);
          moved += recorded['window.screenX'] === 0 && recorded['window.screenY'] === 0 ? 0 : 1;
          narrowed += config['window.outerWidth'] === recorded['window.outerWidth'] ? 0 : 1;
        }
      }
    }
    // The sample holds windows the rule changes, or it would prove nothing.
    expect(moved).toBeGreaterThan(0);
    expect(narrowed).toBeGreaterThan(0);
  }, 60_000);

  it('changes the size of a window larger than its screen, and of no other (F298, F302, F340)', () => {
    const shown = (outerWidth: number, outerHeight: number, x = 0, y = 0) => {
      const config = shownWindow('windows', {
        'screen.width': 1920,
        'screen.height': 1080,
        'window.outerWidth': outerWidth,
        'window.outerHeight': outerHeight,
        'window.screenX': x,
        'window.screenY': y,
      });
      expect(config).not.toHaveProperty(['window.screenX']);
      expect(config).not.toHaveProperty(['window.screenY']);
      return [config['window.outerWidth'], config['window.outerHeight']];
    };
    // Maximized, with a border of 8 pixels: what it covers without one.
    expect(shown(1936, 1048, -8, -8)).toEqual([1920, 1032]);
    expect(shown(1936, 1056, 1912, -8)).toEqual([1920, 1040]);
    // As wide as the screen, and smaller, anywhere.
    expect(shown(1920, 1040)).toEqual([1920, 1040]);
    expect(shown(1280, 700, 300, 120)).toEqual([1280, 700]);
    // Spread over two screens: no border accounts for its width.
    expect(shown(3000, 1000)).toEqual([1920, 984]);
    // Higher: a page reads the display as its screen, which must not be.
    expect(shown(1280, 1300)).toEqual([1280, 1080]);
    expect(shown(1936, 1300)).toEqual([1920, 1032]);
    // A document that says nothing of the window gets nothing.
    expect(shownWindow('windows', { 'screen.width': 1920 })).toEqual({ 'screen.width': 1920 });
  });

  it('ends a window that would cover the whole screen above the taskbar, and no other', () => {
    const height = (
      os: ClaimedOs,
      screen: readonly [number, number],
      outer: readonly [number, number],
    ) =>
      shownWindow(os, {
        'screen.width': screen[0],
        'screen.height': screen[1],
        'window.outerWidth': outer[0],
        'window.outerHeight': outer[1],
      })['window.outerHeight'];
    // Recorded with a maximized window's frame, without one, and higher still.
    expect(height('windows', [1600, 900], [1616, 916])).toBe(852);
    expect(height('windows', [2560, 1440], [2576, 1456])).toBe(1392);
    expect(height('windows', [1920, 1080], [1920, 1080])).toBe(1032);
    expect(height('macos', [1680, 1050], [1680, 1050])).toBe(974);
    expect(height('macos', [1680, 1050], [1680, 1200])).toBe(974);
    // From below the menu bar down to the screen's edge is all of it, too.
    expect(height('macos', [1680, 1050], [1680, 1025])).toBe(974);
    // By the rule, so also on a screen no class has today.
    expect(height('windows', [1280, 800], [1296, 816])).toBe(752);
    // Firefox reports no taskbar on Linux.
    expect(height('linux', [1920, 1080], [1920, 1080])).toBe(1080);
    // As it was recorded: a few pixels below the line, a pixel short of the
    // screen, and as high as the screen but not as wide.
    expect(height('windows', [1920, 1080], [1920, 1040])).toBe(1040);
    expect(height('windows', [1920, 1080], [1920, 1079])).toBe(1079);
    expect(height('windows', [3440, 1440], [1768, 1440])).toBe(1440);
    // On macOS the menu bar is above every window: none ends below the screen.
    expect(height('macos', [3440, 1440], [3440, 1410])).toBe(1410);
    expect(height('macos', [3440, 1440], [1713, 1415])).toBe(1415);
    expect(height('macos', [3440, 1440], [1713, 1440])).toBe(1415);
  });

  it('gives a Windows persona the touch screen a Windows machine has, or none (F62)', () => {
    const drawn = new Set<unknown>();
    for (let n = 0; n < 200; n += 1) {
      const document = generate('windows', seedOf(n));
      const points = generatedOf(document).config['navigator.maxTouchPoints'];
      const { config } = launchPlan(document, request(document), host, '/p/page.pdf');
      // A device without a touch screen says nothing of one.
      expect(config['navigator.maxTouchPoints'], String(n)).toBe(
        points === undefined ? undefined : 10,
      );
      // The document, a stored persona's too, keeps what was drawn.
      expect(generatedOf(document).config['navigator.maxTouchPoints']).toBe(points);
      drawn.add(points);
    }
    // The sample holds counts the rule changes, or it would prove nothing.
    expect(drawn).toContain(undefined);
    expect([...drawn].some((points) => points === 1 || points === 2)).toBe(true);

    const count = 'navigator.maxTouchPoints';
    expect(shownTouch('windows', { [count]: 10 })).toEqual({ [count]: 10 });
    expect(shownTouch('macos', { [count]: 0 })).toEqual({ [count]: 0 });
    expect(shownTouch('windows', {})).toEqual({});
  }, 60_000);

  it('leaves the touch points of the second generator as it wrote them (F62, ADR 0019)', () => {
    const document = generate('windows');
    const generated = generatedOf(document);
    const second: FingerprintDocument = {
      ...document,
      generated: {
        ...generated,
        draw: 0,
        config: { ...generated.config, 'navigator.maxTouchPoints': 5 },
      },
    };
    const { config } = launchPlan(second, request(second), host, '/p/page.pdf');
    expect(config['navigator.maxTouchPoints']).toBe(5);
  });

  it('starts the browser in the interface language a person of the persona’s country installs', () => {
    // Every locale the persona tables give (kage_core::persona::locale).
    const expected: Record<string, string> = {
      'de-AT': 'de',
      'de-DE': 'de',
      'de-CH': 'de',
      'fr-FR': 'fr',
      'fr-BE': 'fr',
      'fr-CH': 'fr',
      'fr-LU': 'fr',
      'fr-CA': 'fr',
      'it-IT': 'it',
      'it-CH': 'it',
      'en-GB': 'en-GB',
      'en-IE': 'en-GB',
      'en-CA': 'en-CA',
      'en-US': 'en-US',
      'nl-NL': 'nl',
      'nl-BE': 'nl',
      'es-ES': 'es-ES',
      'pl-PL': 'pl',
      'pt-PT': 'pt-PT',
      'ro-RO': 'ro',
      'sv-SE': 'sv-SE',
    };
    for (const [locale, ui] of Object.entries(expected)) {
      expect(firefoxUiLocale(locale, host.locales), locale).toBe(ui);
      expect(host.locales, locale).toContain(ui);
    }
    expect(firefoxUiLocale('pt-BR', host.locales)).toBe('pt-BR');
    expect(firefoxUiLocale('es-MX', host.locales)).toBe('es-MX');
    // A language the table does not know, and a build without the language.
    expect(firefoxUiLocale('xx-YY', host.locales)).toBe('en-US');
    expect(firefoxUiLocale('de-DE', ['en-US'])).toBe('en-US');
    const document = generate('windows');
    expect(
      launchPlan(document, request(document, { locale: 'en-GB' }), host, '/p/page.pdf').preferences[
        'intl.locale.requested'
      ],
    ).toBe('en-GB');
    expect(
      launchPlan(document, request(document), host, '/p/page.pdf').preferences[
        'intl.locale.requested'
      ],
    ).toBe('de');
  });

  it('gives WebGPU to the systems whose Firefox has it, with a blocked adapter', () => {
    const blocked = { 'dom.webgpu.enabled': true, 'gfx.blacklist.webgpu': 4 };
    expect(webgpuPreferences('windows', {})).toEqual(blocked);
    expect(webgpuPreferences('macos', { 'webGl:vendor': 'Apple Inc.' })).toEqual(blocked);
    expect(webgpuPreferences('macos', { 'webGl:renderer': 'Apple M2, or similar' })).toEqual(
      blocked,
    );
    expect(webgpuPreferences('macos', { 'webGl:vendor': 'Intel Inc.' })).toEqual({});
    expect(webgpuPreferences('linux', {})).toEqual({});
    const document = generate('windows');
    expect(launchPlan(document, request(document), host, '/p/page.pdf').preferences).toMatchObject(
      blocked,
    );
  });

  it('gives each claimed system its own fonts by an absolute path, unhinted except for Linux', () => {
    for (const os of SYSTEMS) {
      const document = generate(os);
      const { fontconfig } = launchPlan(document, request(document), host, '/p/page.pdf');
      expect(fontconfig).toContain(`<dir>${path.join(host.installDir, 'fonts')}</dir>`);
      expect(fontconfig).not.toContain('prefix="cwd"');
      // A Linux claim keeps the build's own setting, the light autohinter
      // since 156 (whole-pixel advances were a tell there too).
      expect(fontconfig).toContain(
        os === 'linux' ? '<const>hintslight</const>' : '<const>hintnone</const>',
      );
      expect(
        fontconfig.includes('<edit name="hinting" mode="assign"><bool>false</bool></edit>'),
      ).toBe(os !== 'linux');
    }
    // The generic families are the claimed system's own.
    expect(personaFontconfig('windows', host.fontconfig.windows, '/opt/camoufox')).toMatch(
      /<string>monospace<\/string>\s*<\/test>\s*<edit[^>]*>\s*<string>Consolas<\/string>/,
    );
    // A build whose file changed must be looked at, not launched.
    expect(() => personaFontconfig('windows', '<fontconfig/>', '/opt/camoufox')).toThrow(/changed/);
    expect(() =>
      personaFontconfig('macos', '<dir prefix="cwd">fonts</dir>', '/opt/camoufox'),
    ).toThrow(/hinting/);
  });

  it('refuses another screen than the fingerprint has, a locale without a region, a host without CPUs', () => {
    const document = generate('windows');
    const plan =
      (change: Partial<OpenContextRequest>, facts: HostFacts = host) =>
      () =>
        launchPlan(document, request(document, change), facts, '/p/page.pdf');
    expect(plan({ screen: { ...document.native.screen, height: 901 } })).toThrow(
      expect.objectContaining({ code: 'invalid_request' }) as Error,
    );
    expect(plan({ locale: 'de' })).toThrow(/needs a locale with a region/);
    expect(plan({}, { ...host, cpus: [] })).toThrow(
      expect.objectContaining({ code: 'internal' }) as Error,
    );
  });
});

describe('the engine before it launches anything', () => {
  it('names the directories of a profile', () => {
    expect(profilePaths('/var/lib/kage/personas/p1')).toEqual({
      userData: '/var/lib/kage/personas/p1/user-data',
      home: '/var/lib/kage/personas/p1/home',
      fontconfig: '/var/lib/kage/personas/p1/home/fontconfig',
      keptHeads: '/var/lib/kage/personas/p1/kept-heads.json',
      build: '/var/lib/kage/personas/p1/omni.sha256',
    });
  });

  it('removes the startup cache of a profile that last started under another build', async () => {
    const profile = await mkdtemp(path.join(tmpdir(), 'kage-firefox-profile-'));
    const paths = profilePaths(profile);
    const cache = path.join(paths.userData, 'startupCache');
    // A new profile: nothing to remove, and it notes the build.
    await mkdir(paths.userData, { recursive: true });
    expect(await matchProfileToBuild(paths, 'a'.repeat(64))).toBe(false);
    expect(await readFile(paths.build, 'utf8')).toBe(`${'a'.repeat(64)}\n`);

    // The browser ran: it left compiled scripts and everything else.
    await mkdir(cache);
    await writeFile(path.join(cache, 'scriptCache-child.bin'), 'the script that was patched');
    await writeFile(path.join(paths.userData, 'cookies.sqlite'), 'cookies');
    // The same build again: the cache is the browser's to keep.
    expect(await matchProfileToBuild(paths, 'a'.repeat(64))).toBe(false);
    expect(await exists(path.join(cache, 'scriptCache-child.bin'))).toBe(true);

    // Another archive at the same place: the cache goes, the rest stays.
    expect(await matchProfileToBuild(paths, 'b'.repeat(64))).toBe(true);
    expect(await exists(cache)).toBe(false);
    expect(await readFile(path.join(paths.userData, 'cookies.sqlite'), 'utf8')).toBe('cookies');
    expect(await readFile(paths.build, 'utf8')).toBe(`${'b'.repeat(64)}\n`);
    expect(await matchProfileToBuild(paths, 'b'.repeat(64))).toBe(false);

    // A profile of a release that knows no note.
    await rm(paths.build);
    await mkdir(cache);
    await writeFile(path.join(cache, 'scriptCache-child.bin'), 'the released script');
    expect(await matchProfileToBuild(paths, 'b'.repeat(64))).toBe(true);
    expect(await exists(cache)).toBe(false);
  });

  it('removes that cache as it opens a context, before the browser starts', async () => {
    const personas = await mkdtemp(path.join(tmpdir(), 'kage-firefox-cache-'));
    const engine = new FirefoxEngine(
      {
        personasDir: personas,
        gl: 'llvmpipe',
        selftestPages: [],
        log: silentLog,
      },
      // A browser that ends at once: what was there before it started is what counts.
      { ...host, binary: '/bin/false' },
    );
    const paths = profilePaths(path.join(personas, 'personas', 'p1'));
    const cache = path.join(paths.userData, 'startupCache');
    await mkdir(cache, { recursive: true });
    await writeFile(path.join(cache, 'scriptCache.bin'), 'the released script');
    await expect(engine.openContext(request(generate('windows')))).rejects.toMatchObject({
      code: 'browser_launch_failed',
    });
    expect(await exists(path.join(cache, 'scriptCache.bin'))).toBe(false);
    expect(await readFile(paths.build, 'utf8')).toBe(`${CAMOUFOX_OMNI_SHA256}\n`);
    await engine.close();
  });

  it('starts no browser where the driver would keep every body', async () => {
    const responses = driverResponses();
    expect(() => {
      checkBodies(responses);
    }).not.toThrow();
    const launch = vi
      .spyOn(firefox, 'launchPersistentContext')
      .mockRejectedValue(new Error('no browser in this test'));
    const body = vi
      .spyOn(responses?.prototype as { internalBody(): unknown }, 'internalBody')
      .mockImplementation(() => ({}));
    const engine = new FirefoxEngine(
      {
        personasDir: await mkdtemp(path.join(tmpdir(), 'kage-firefox-bodies-')),
        gl: 'llvmpipe',
        selftestPages: [],
        log: silentLog,
      },
      host,
    );
    // No display either: the test ends where the browser would start.
    Object.assign(engine, {
      displays: {
        start: () =>
          Promise.resolve({ number: 99, display: { name: ':99', stop: () => Promise.resolve() } }),
        release: () => undefined,
      },
    });
    try {
      const refused = await engine
        .openContext(request(generate('windows')))
        .catch((error: unknown) => error);
      expect(refused).toMatchObject({ code: 'browser_launch_failed' });
      expect((refused as EngineError).message).toContain('the body of every response');
      expect(launch).not.toHaveBeenCalled();
    } finally {
      body.mockRestore();
      launch.mockRestore();
    }
  });

  it('watches the windows of the display before the browser starts, and no more where it does not start', async () => {
    const did: string[] = [];
    const watch = vi.spyOn(WindowFocus.prototype, 'watch').mockImplementation(() => {
      did.push('watch');
      return Promise.resolve();
    });
    const end = vi.spyOn(WindowFocus.prototype, 'end').mockImplementation(() => {
      did.push('end');
    });
    const launch = vi.spyOn(firefox, 'launchPersistentContext').mockImplementation(() => {
      did.push('launch');
      return Promise.reject(new Error('no browser in this test'));
    });
    const engine = new FirefoxEngine(
      {
        personasDir: await mkdtemp(path.join(tmpdir(), 'kage-firefox-watch-')),
        gl: 'llvmpipe',
        selftestPages: [],
        log: silentLog,
      },
      host,
    );
    const stop = () => {
      did.push('stop');
      return Promise.resolve();
    };
    Object.assign(engine, {
      displays: {
        start: () => Promise.resolve({ number: 99, display: { name: ':99', stop } }),
        release: () => undefined,
      },
    });
    try {
      await expect(engine.openContext(request(generate('windows')))).rejects.toMatchObject({
        code: 'browser_launch_failed',
      });
      expect(did).toEqual(['watch', 'launch', 'end', 'stop']);
    } finally {
      launch.mockRestore();
      end.mockRestore();
      watch.mockRestore();
    }
  });

  it('generates through the engine, and refuses to open what is not its own', async () => {
    const root = await mkdtemp(path.join(tmpdir(), 'kage-firefox-unit-'));
    await mkdir(path.join(root, 'personas'), { recursive: true });
    const engine = new FirefoxEngine(
      {
        personasDir: path.join(root, 'personas'),
        gl: 'llvmpipe',
        selftestPages: [],
        log: silentLog,
      },
      host,
    );
    expect(engine.status()).toEqual({ browserVersion: '156.0.1' });
    const generated = await engine.generatePersona({
      seed: SEED,
      claimed_os: 'macos',
      languages: LANGUAGES,
      generator: 'camoufox-js',
    });
    expect(generated.summary).toMatchObject({
      engine: 'firefox',
      claimed_os: 'macos',
      browser_major: 156,
      platform: 'MacIntel',
    });
    await expect(
      engine.generatePersona({
        seed: SEED,
        claimed_os: 'macos',
        languages: LANGUAGES,
        generator: 'camoufox-js',
        browser_major: 1,
      }),
    ).rejects.toMatchObject({ code: 'browser_major_mismatch' });
    // It has two generators and takes neither for the one that was meant.
    await expect(
      engine.generatePersona({
        seed: SEED,
        claimed_os: 'macos',
        languages: LANGUAGES,
        generator: null,
      }),
    ).rejects.toMatchObject({ code: 'invalid_request' });
    const document = generated.fingerprint as FingerprintDocument;
    await expect(
      engine.openContext(request({ ...document, engine: 'chromium' })),
    ).rejects.toMatchObject({ code: 'invalid_request' });
    const older = await engine
      .openContext(request({ ...document, browser_version: '152.0.4' }))
      .catch((error: unknown) => error);
    expect(older).toMatchObject({ code: 'browser_major_mismatch' });
    expect((older as EngineError).message).toContain('POST /v1/personas/upgrade');
    await engine.close();
  });
});

/** A document of this build as Firefox `major` would have made it: the same device, an older browser. */
const asOf = (document: FingerprintDocument, version: string): FingerprintDocument => {
  const major = Number(version.split('.')[0]);
  const userAgent = firefoxUserAgentOf(document.user_agent, 156, major);
  const generated = generatedOf(document);
  return {
    ...document,
    browser_version: version,
    user_agent: userAgent,
    generated: {
      ...generated,
      config: { ...generated.config, 'navigator.userAgent': userAgent },
    },
  };
};

describe('moving a persona to a newer Firefox', () => {
  it("rewrites the major in both places of a Firefox User-Agent, and nothing that isn't one", () => {
    for (const os of SYSTEMS) {
      const userAgent = generate(os).user_agent;
      const older = firefoxUserAgentOf(userAgent, 156, 152);
      expect(older).toContain('rv:152.0)');
      expect(older.endsWith('Firefox/152.0')).toBe(true);
      expect(firefoxUserAgentOf(older, 152, 156)).toBe(userAgent);
    }
    expect(() =>
      firefoxUserAgentOf(
        'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/155.0.0.0 Safari/537.36',
        152,
        156,
      ),
    ).toThrow(expect.objectContaining({ code: 'invalid_request' }) as Error);
  });

  it('gives a persona moved from Firefox 152 the document a new one of this build has', () => {
    for (const os of SYSTEMS) {
      const made = generate(os);
      const moved = upgradeFingerprint(asOf(made, '152.0.4'), host.version);
      expect(moved.upgraded, os).toBe(true);
      expect(moved.document, os).toEqual(made);
      // A document of this build stays as it is.
      expect(upgradeFingerprint(made, host.version)).toEqual({ document: made, upgraded: false });
    }
    const made = generate('windows');
    expect(() => upgradeFingerprint({ ...made, engine: 'chromium' }, host.version)).toThrow(
      expect.objectContaining({ code: 'invalid_request' }) as Error,
    );
    // A browser does not go back to an older major.
    expect(() => upgradeFingerprint(asOf(made, '157.0'), host.version)).toThrow(
      expect.objectContaining({ code: 'browser_major_mismatch' }) as Error,
    );
  });

  it('leaves a persona the graphics card it was made with (F303)', () => {
    // A persona made before the rule. It holds for later changes: nothing
    // touched a stored card before F303 either.
    const cards = Array.from({ length: 200 }, (_, n) => generate('macos', seedOf(n))).map(
      (document) => ({ document, card: generatedOf(document).config['webGl:renderer'] as string }),
    );
    const [made, card] =
      cards
        .flatMap(({ document }) =>
          cards.map((other): [FingerprintDocument, string] => [document, other.card]),
        )
        .find(
          ([document, other]) => !cardFits('macos', other, document.native.hardware_concurrency),
        ) ?? [];
    if (made === undefined || card === undefined) {
      throw new Error('every card fits every Mac');
    }
    const generated = generatedOf(made);
    const before: FingerprintDocument = {
      ...made,
      generated: { ...generated, config: { ...generated.config, 'webGl:renderer': card } },
    };
    expect(launchPlan(before, request(before), host, '/p/page.pdf').config['webGl:renderer']).toBe(
      card,
    );
    const moved = upgradeFingerprint(asOf(before, '152.0.4'), host.version);
    expect(moved).toEqual({ document: before, upgraded: true });
  }, 60_000);

  it('moves a document through the engine', async () => {
    const engine = new FirefoxEngine(
      {
        personasDir: await mkdtemp(path.join(tmpdir(), 'kage-firefox-up-')),
        gl: 'llvmpipe',
        selftestPages: [],
        log: silentLog,
      },
      host,
    );
    const made = generate('macos');
    const answer = await engine.upgradePersona({ fingerprint: asOf(made, '152.0.4') });
    expect(answer).toMatchObject({ upgraded: true, summary: { browser_major: 156 } });
    expect(answer.fingerprint).toEqual(made);
    await expect(
      engine.upgradePersona({ fingerprint: { not: 'a document' } }),
    ).rejects.toMatchObject({ code: 'invalid_request' });
    await engine.close();
  });

  it('keeps the profile as it was before its first start under a newer major, once', async () => {
    const personas = await mkdtemp(path.join(tmpdir(), 'kage-firefox-keep-'));
    const profileDir = path.join(personas, 'firefox', 'p1');
    const { userData } = profilePaths(profileDir);
    await mkdir(path.join(userData, 'cache2'), { recursive: true });
    await mkdir(path.join(userData, 'startupCache'), { recursive: true });
    await writeFile(
      path.join(userData, 'compatibility.ini'),
      '[Compatibility]\nLastVersion=152.0.4-beta.30_20260831224106/20260831224106\n',
    );
    await writeFile(path.join(userData, 'cookies.sqlite'), 'the cookies');
    await writeFile(path.join(userData, 'cache2', 'entry'), 'a cached page');
    await symlink('127.0.0.1:+4242', path.join(userData, 'lock'));
    expect(await profileMajor(userData)).toBe(152);
    const keep = (hostVersion = host.version, dir = profileDir) =>
      keepBeforeUpgrade({
        personasDir: personas,
        personaId: '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e',
        profileDir: dir,
        relativeProfileDir: 'firefox/p1',
        userData: profilePaths(dir).userData,
        hostVersion,
        now: new Date('2026-10-18T20:00:00Z'),
      });

    // Not for a profile of this major or a newer one.
    expect(await keep('152.0.4')).toBeNull();
    const kept = await keep();
    expect(kept).toBe(keptProfileDir(personas, '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e'));
    expect(kept).toBe(path.join(personas, '.upgrade', '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e'));
    const keptData = path.join(kept ?? '', 'user-data');
    expect(await readFile(path.join(keptData, 'cookies.sqlite'), 'utf8')).toBe('the cookies');
    expect(await readFile(path.join(keptData, 'compatibility.ini'), 'utf8')).toContain('152.0.4');
    // Caches Firefox builds again, and a lock of a browser, are left out.
    for (const left of ['cache2', 'startupCache', 'lock']) {
      expect(await exists(path.join(keptData, left)), left).toBe(false);
    }
    expect(JSON.parse(await readFile(path.join(kept ?? '', 'upgrade.json'), 'utf8'))).toEqual({
      persona_id: '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e',
      profile_dir: 'firefox/p1',
      from_major: 152,
      to_version: '156.0.1',
      copied_at: '2026-10-18T20:00:00.000Z',
    });
    // The first copy is the profile as it was: a later open takes none.
    await writeFile(path.join(userData, 'cookies.sqlite'), 'cookies of the new browser');
    expect(await keep()).toBeNull();
    expect(await readFile(path.join(keptData, 'cookies.sqlite'), 'utf8')).toBe('the cookies');
    // A new profile has nothing to keep.
    const fresh = path.join(personas, 'firefox', 'p2');
    expect(await keep(host.version, fresh)).toBeNull();
    expect(await profileMajor(profilePaths(fresh).userData)).toBeNull();
    // A copy that cannot be written leaves nothing half written behind.
    const blocked = await mkdtemp(path.join(tmpdir(), 'kage-firefox-blocked-'));
    await writeFile(path.join(blocked, '.upgrade'), 'a file where the directory goes');
    await expect(
      keepBeforeUpgrade({
        personasDir: blocked,
        personaId: 'p1',
        profileDir,
        relativeProfileDir: 'firefox/p1',
        userData,
        hostVersion: host.version,
        now: new Date(),
      }),
    ).rejects.toThrow();
  });
});

describe('classifyNavigationError', () => {
  const error = (message: string, name = 'Error') => Object.assign(new Error(message), { name });

  it("names a failure by Firefox's own error", () => {
    expect(classifyNavigationError(error('page.goto: NS_ERROR_UNKNOWN_HOST'))).toEqual({
      code: 'navigation_failed',
      message: 'page.goto: NS_ERROR_UNKNOWN_HOST',
      net_error: 'NS_ERROR_UNKNOWN_HOST',
    });
    expect(
      classifyNavigationError(error('page.goto: NS_ERROR_PROXY_CONNECTION_REFUSED')).code,
    ).toBe('proxy_failed');
    expect(
      classifyNavigationError(error('page.goto: NS_ERROR_PROXY_FORBIDDEN\nCall log:')).net_error,
    ).toBe('NS_ERROR_PROXY_FORBIDDEN');
    expect(classifyNavigationError(error('page.goto: NS_ERROR_UNKNOWN_PROXY_HOST')).code).toBe(
      'proxy_failed',
    );
    expect(classifyNavigationError(error('page.goto: NS_BINDING_ABORTED')).code).toBe('aborted');
    expect(classifyNavigationError(error('page.goto: Download is starting')).code).toBe('aborted');
    expect(
      classifyNavigationError(error('page.goto: Target page, context or browser has been closed'))
        .code,
    ).toBe('aborted');
    expect(classifyNavigationError(error('Timeout 1000ms exceeded.', 'TimeoutError')).code).toBe(
      'timeout',
    );
    // Where Firefox shows its own error page the driver gives no name.
    expect(
      classifyNavigationError(
        error('page.goto: Navigation to "x" is interrupted by another navigation to "x"'),
      ),
    ).toMatchObject({ code: 'navigation_failed', net_error: null });
    expect(classifyNavigationError('odd')).toMatchObject({
      code: 'navigation_failed',
      message: 'odd',
    });
  });
});

describe('a picture larger than Firefox draws (F333)', () => {
  it('is cut to the longest side and to what one answer of the driver holds', () => {
    expect(pictureOf({ width: 1200, height: 40_000 })).toEqual({ width: 1200, height: 32_767 });
    expect(pictureOf({ width: 40_000, height: 900 })).toEqual({ width: 32_767, height: 900 });
    const kept = pictureOf({ width: 1920, height: 40_000 });
    expect(kept).toEqual({ width: 1920, height: 25_000 });
    // Three bytes a pixel, in base64, with room for what is around them.
    expect(kept.width * kept.height * 4).toBeLessThan(MESSAGE_LIMITS.answer * 0.96);
    expect(pictureOf({ width: 1920, height: 1080 })).toEqual({ width: 1920, height: 1080 });
  });

  it('is told from any other failure by the words of the driver', () => {
    for (const [words, told] of [
      ['Cannot take screenshot larger than 32767', true],
      ['Cannot take screenshot with more than 472907776 pixels', true],
      ['Target page, context or browser has been closed', false],
    ] as const) {
      expect(isTooLarge(new Error(`Protocol error (Page.screenshot): ${words}`)), words).toBe(told);
    }
  });
});

describe('joinedHeaders (F190)', () => {
  it('makes the pieces the driver split at commas one field line again', () => {
    // As playwright-core 1.62.1 hands Firefox's head over: every value split at its commas.
    const split = [
      { name: 'Content-Type', value: 'text/html; charset=utf-8' },
      { name: 'Last-Modified', value: 'Tue' },
      { name: 'Last-Modified', value: '03 Nov 2026 20:00:00 GMT' },
      { name: 'x-list', value: 'one' },
      { name: 'X-List', value: 'two' },
      { name: 'x-list', value: 'three' },
      { name: 'Set-Cookie', value: 'a=1; Expires=Wed' },
      { name: 'Set-Cookie', value: 'b=2' },
      { name: 'ETag', value: '"v1"' },
    ];
    expect(joinedHeaders(split)).toEqual([
      { name: 'Content-Type', value: 'text/html; charset=utf-8' },
      { name: 'Last-Modified', value: 'Tue, 03 Nov 2026 20:00:00 GMT' },
      { name: 'x-list', value: 'one, two, three' },
      // Firefox's own lines: the driver split them at line feeds, not commas.
      { name: 'Set-Cookie', value: 'a=1; Expires=Wed' },
      { name: 'Set-Cookie', value: 'b=2' },
      { name: 'ETag', value: '"v1"' },
    ]);
    expect(joinedHeaders([])).toEqual([]);
  });

  it('gives each line Firefox joined with a line feed as a line of its own (browser-01)', () => {
    // Two `WWW-Authenticate` lines of a 401 and of a page, as the driver
    // hands them over: Firefox joined them with a line feed, and the
    // driver split the value at its commas.
    expect(
      joinedHeaders([
        { name: 'Content-Type', value: 'text/html' },
        { name: 'WWW-Authenticate', value: 'Negotiate\nNTLM' },
      ]),
    ).toEqual([
      { name: 'Content-Type', value: 'text/html' },
      { name: 'WWW-Authenticate', value: 'Negotiate' },
      { name: 'WWW-Authenticate', value: 'NTLM' },
    ]);
    expect(
      joinedHeaders([
        { name: 'www-authenticate', value: 'Basic realm="a' },
        { name: 'www-authenticate', value: 'b"\nBearer realm="x"' },
        { name: 'www-authenticate', value: 'error="invalid_token"' },
        { name: 'Proxy-Authenticate', value: 'Basic realm="p"\nDigest realm="q"' },
      ]),
    ).toEqual([
      { name: 'www-authenticate', value: 'Basic realm="a, b"' },
      { name: 'www-authenticate', value: 'Bearer realm="x", error="invalid_token"' },
      { name: 'Proxy-Authenticate', value: 'Basic realm="p"' },
      { name: 'Proxy-Authenticate', value: 'Digest realm="q"' },
    ]);
    // No value of the result holds a line feed.
    expect(
      joinedHeaders([{ name: 'X-Odd', value: 'a\n\nb' }]).every(
        (line) => !line.value.includes('\n'),
      ),
    ).toBe(true);
  });
});
