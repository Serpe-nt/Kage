import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';

import type { ClaimedOs } from '@kage/contract';
import {
  EngineError,
  SeededRandom,
  withSeededMathRandom,
  type DeviceRequest,
  type FingerprintDocument,
} from '@kage/engine-core';

import {
  SHORT,
  documentOf,
  installedMajor,
  type CamoufoxConfig,
  type GeneratedFirefox,
  type GenerationFacts,
} from './fingerprint.js';
import { FPGEN_MODEL_TAG, verifyFpgenModel } from './fpgen-model.js';
import {
  CONFIG_CHECKS,
  DEVICE_CHECKS,
  currentUserAgent,
  recordedDevice,
  refusedBy,
  type RecordedDevice,
} from './official-checks.js';

/**
 * The second generator of the Firefox engine (ADR 0019): the devices,
 * graphics cards, font lists and speech voices of Camoufox's own launcher,
 * npm `camoufox`, for personas made while the operator asks for it.
 *
 * Three modules of the package are used and nothing else of it. What the
 * launcher corrects in a device it drew (`fixNavigatorArch`,
 * `clampWindowDimensions`, `raiseScreenToModernFloor` and the like, and the
 * window position its `fromFpgen` makes up where a record says 0) is not
 * called: a device is taken as it was recorded, or refused.
 */

const require = createRequire(import.meta.url);

/** The parts of the launcher and its generator this engine calls. */
interface Launcher {
  /** `fpgen-js`: one recorded device under conditions, drawn with `Math.random`. */
  generate(conditions: Record<string, unknown>): Record<string, unknown>;
  /** The recorded values of one node under conditions, with their probabilities. */
  trace(
    target: string,
    conditions: Record<string, unknown>,
  ): { readonly value: unknown; readonly probability: number }[];
  /** The WebGL values of a recorded card. */
  webglForGpu(os: string, vendor: string, renderer: string, seed: number): Record<string, unknown>;
  /** The families of one plausible machine. */
  fonts(os: ClaimedOs, seed: number, locale: string): string[];
  /** The speech voices of one. */
  voices(os: ClaimedOs, locale: string, seed: number): Record<string, unknown>[];
  /** Its cameras and microphones. */
  mediaDevices(os: string, seed: number): Record<string, unknown>;
  /** The launcher's own rules about a whole device; empty when it is coherent. */
  validate(config: Record<string, unknown>, os: string): { readonly rule: string }[];
}

/** How `fpgen` names the systems. */
const FPGEN_OS: Readonly<Record<ClaimedOs, string>> = {
  windows: 'Windows',
  macos: 'macOS',
  linux: 'Linux',
};

/** A screen of a persona, in pixels. */
export interface ScreenSize {
  readonly width: number;
  readonly height: number;
}

/**
 * The screens this generator makes personas for: every class of Kage's own
 * table (`kage_core::persona::screen`) whose passing windows have at least
 * three sizes in the pinned model as they were recorded, and at least two as
 * the launch plan has them shown (`shownWindow`). A test counts both in the
 * installed model and holds the table on Kage's side to this list, so that a
 * new model cannot bring a class of one device unnoticed.
 */
export const OFFICIAL_SCREENS: Readonly<Record<ClaimedOs, readonly ScreenSize[]>> = {
  windows: [
    { width: 1920, height: 1080 },
    { width: 2560, height: 1440 },
    { width: 3440, height: 1440 },
  ],
  // No class has three windows that are taken (ADR 0019): Kage has macOS
  // personas made by the first generator.
  macos: [],
  // Not measured: no persona of the default mix claims it on this engine.
  linux: [],
};

/** How many devices are drawn for one seed before the request is refused. */
export const MOST_DRAWS = 20;

/**
 * Families of the launcher's lists the build does not show, with the family
 * that brings them along when it is listed itself; `null` when none does.
 * A page that measures text would find the persona's list to be short.
 */
const NEVER_SHOWN: ReadonlyMap<string, string | null> = new Map([
  ['GB18030 Bitmap', null],
  ['MuktaMahee Regular', 'Mukta Mahee'],
  ['Noto Sans Canadian Aboriginal Regular', 'Noto Sans Canadian Aboriginal'],
]);

/** A list of families without those the build would not show of it. */
export function shownFamilies(families: readonly string[]): string[] {
  const listed = new Set(families);
  return families.filter((family) => {
    const with_ = NEVER_SHOWN.get(family);
    return with_ === undefined || (with_ !== null && listed.has(with_));
  });
}

/** The installed version of the official launcher. */
export function officialLauncherVersion(): string {
  // The package exports its entry point's directory only by path.
  const manifest = path.join(path.dirname(require.resolve('camoufox')), '..', 'package.json');
  return (JSON.parse(readFileSync(manifest, 'utf8')) as { version: string }).version;
}

/** Name and version of the generator, as a document records it. */
export function officialGeneratorId(facts: GenerationFacts): string {
  return `camoufox@${officialLauncherVersion()}+fpgen-${FPGEN_MODEL_TAG}+camoufox-${facts.version}-${facts.release}`;
}

/** The camera and microphone keys a document takes: their names are read by no page. */
const MEDIA_KEYS = [
  'mediaDevices:enabled',
  'mediaDevices:micros',
  'mediaDevices:webcams',
  'mediaDevices:speakers',
] as const;

const conditionsOf = (os: ClaimedOs, sizes: readonly ScreenSize[]) => ({
  browser: 'Firefox',
  os: FPGEN_OS[os],
  screen: (screen: ScreenSize) =>
    sizes.some(({ width, height }) => screen.width === width && screen.height === height),
});

/** The second generator, with its model checked and its modules loaded. */
export class OfficialGenerator {
  private constructor(private readonly launcher: Launcher) {}

  /**
   * Checks the model and loads the launcher's modules. Nothing is
   * downloaded: a model that is not there is an error.
   *
   * @throws {EngineError} `browser_launch_failed` without the pinned model.
   */
  static async load(modelDir: string): Promise<OfficialGenerator> {
    await verifyFpgenModel(modelDir);
    const fpgen = await import('fpgen-js');
    const fingerprints = await import('camoufox/dist/fingerprints.js');
    const webgl = await import('camoufox/dist/webgl.js');
    const coherence = await import('camoufox/dist/coherence.js');
    // The launcher names a directory of its own as it is loaded: this comes after.
    fpgen.setModelDir(modelDir);
    return new OfficialGenerator({
      generate: (conditions) => fpgen.generate(conditions),
      // A list for a node of the network, which is all that is asked for.
      trace: (target, conditions) =>
        fpgen.trace(target, conditions) as ReturnType<Launcher['trace']>,
      webglForGpu: (os, vendor, renderer, seed) => webgl.webglForGpu(os, vendor, renderer, seed),
      fonts: (os, seed, locale) => fingerprints.generateRandomFontSubset(os, seed, false, locale),
      voices: (os, locale, seed) =>
        fingerprints.generateRandomVoiceSubset(os, locale, seed) as unknown as Record<
          string,
          unknown
        >[],
      mediaDevices: (os, seed) => fingerprints.drawMediaDevices(os, seed),
      validate: (config, os) => coherence.validate(config, os),
    });
  }

  /**
   * Every window the model recorded on a screen, as a device of the class
   * would have it, with its share of the draws. For the test that counts
   * the sizes of a class.
   */
  recordedWindows(
    os: ClaimedOs,
    size: ScreenSize,
  ): { readonly window: RecordedDevice['window']; readonly share: number }[] {
    return this.launcher
      .trace('window', conditionsOf(os, [size]))
      .map(({ value, probability }) => ({
        window: value as RecordedDevice['window'],
        share: probability,
      }));
  }

  /**
   * Generates the fingerprint document of a Firefox persona.
   *
   * Up to {@link MOST_DRAWS} devices are drawn from the persona's seed and
   * the first that passes every check is taken as it is; the document says
   * which draw it was. The same seed and request give the same document,
   * byte for byte.
   *
   * @throws {EngineError} `browser_major_mismatch`; `invalid_request` for a
   *   screen or system this generator has no devices for, and when every
   *   draw was refused, naming the checks and how often each refused.
   */
  generate(request: DeviceRequest, facts: GenerationFacts): FingerprintDocument {
    const major = installedMajor(request, facts);
    const os = request.claimed_os;
    const bounds = request.screen;
    const sizes = OFFICIAL_SCREENS[os].filter(
      ({ width, height }) =>
        width >= (bounds?.min_width ?? 0) &&
        width <= (bounds?.max_width ?? Infinity) &&
        height >= (bounds?.min_height ?? 0) &&
        height <= (bounds?.max_height ?? Infinity),
    );
    if (sizes.length === 0) {
      const offered = OFFICIAL_SCREENS[os].map(({ width, height }) => `${width}x${height}`);
      throw new EngineError(
        'invalid_request',
        `the generator \`camoufox\` makes no ${os} persona with this screen; it has ${offered.length === 0 ? 'none for this system' : offered.join(', ')}`,
      );
    }
    const refused = new Map<string, number>();
    for (let draw = 0; draw < MOST_DRAWS; draw += 1) {
      const made = this.draw(request, os, major, sizes, draw);
      if (Array.isArray(made)) {
        for (const check of made) {
          refused.set(check, (refused.get(check) ?? 0) + 1);
        }
        continue;
      }
      return documentOf(request, facts, {
        generator: officialGeneratorId(facts),
        generated: made,
        // Never used: a device without a screen is no device.
        smallest: { width: 0, height: 0 },
      });
    }
    const reasons = [...refused]
      .sort(([, a], [, b]) => b - a)
      .map(([check, times]) => `${check} ${String(times)}`);
    throw new EngineError(
      'invalid_request',
      `no device of ${String(MOST_DRAWS)} drawn passes the checks of the generator \`camoufox\`; refused by ${reasons.join(', ')}`,
    );
  }

  /** One draw: the generated part of a document, or the names of the checks that refuse it. */
  private draw(
    request: DeviceRequest,
    os: ClaimedOs,
    major: number,
    sizes: readonly ScreenSize[],
    draw: number,
  ): GeneratedFirefox | string[] {
    const label = `camoufox-official/draw-${String(draw)}`;
    const record = withSeededMathRandom(request.seed, label, () =>
      this.launcher.generate(conditionsOf(os, sizes)),
    );
    const device = recordedDevice(record);
    if (device === null) {
      return ['incomplete_record'];
    }
    const facts = { os, major };
    const refusals = refusedBy(DEVICE_CHECKS, device, facts);
    if (refusals.length > 0) {
      return refusals;
    }

    const { navigator, screen, window, gpu } = device;
    const random = new SeededRandom(request.seed, `${label}/config`);
    const seed = () => random.integer(1, 4_294_967_295);
    // The device's own card, not the one the launcher would draw again.
    const { webGl2Enabled, ...webgl } = this.launcher.webglForGpu(
      SHORT[os],
      gpu.vendor,
      gpu.renderer,
      seed(),
    );
    const locale = request.languages[0] ?? 'en-US';
    const media = this.launcher.mediaDevices(SHORT[os], seed());
    const config = {
      'navigator.userAgent': currentUserAgent(navigator.userAgent, major) ?? '',
      'navigator.appVersion': navigator.appVersion,
      'navigator.platform': navigator.platform,
      'navigator.oscpu': navigator.oscpu,
      'navigator.hardwareConcurrency': navigator.hardwareConcurrency,
      // Firefox 156 answers 5 for every screen that takes more than one touch.
      'navigator.maxTouchPoints': navigator.maxTouchPoints > 1 ? 5 : navigator.maxTouchPoints,
      // The space a taskbar leaves (`screen.avail*`) is not taken over:
      // Firefox 156 works it out from the screen.
      'screen.width': screen.width,
      'screen.height': screen.height,
      'screen.colorDepth': screen.colorDepth,
      'screen.pixelDepth': screen.pixelDepth,
      'window.outerWidth': window.outerWidth,
      'window.outerHeight': window.outerHeight,
      'window.screenX': window.screenX,
      'window.screenY': window.screenY,
      ...webgl,
      fonts: shownFamilies(this.launcher.fonts(os, seed(), locale)),
      voices: this.launcher.voices(os, locale, seed()),
      'voices:blockIfNotDefined': true,
      ...Object.fromEntries(MEDIA_KEYS.map((key) => [key, media[key]])),
      'audio:seed': seed(),
      'AudioContext:sampleRate': random.chance(0.8) ? 48_000 : 44_100,
      'AudioContext:maxChannelCount': 2,
    } as CamoufoxConfig;
    const found = [
      ...refusedBy(CONFIG_CHECKS, config, facts),
      ...this.launcher.validate(config, SHORT[os]).map(({ rule }) => rule.replaceAll('-', '_')),
    ];
    return found.length > 0
      ? found
      : {
          fingerprint: device as unknown as Record<string, unknown>,
          config,
          webgl2: webGl2Enabled === true,
          draw,
        };
  }
}
