import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';

import type { ClaimedOs } from '@kage/contract';
import {
  EngineError,
  FINGERPRINT_SCHEMA,
  majorOfVersion,
  withSeededMathRandom,
  type DeviceRequest,
  type FingerprintDocument,
} from '@kage/engine-core';
import { FingerprintGenerator } from 'fingerprint-generator';

import { linuxChromeUserAgent } from './host.js';

const require = createRequire(import.meta.url);

/**
 * The installed version of the generator. Its manifest is not exported, so
 * the file is read next to the entry point.
 */
export function generatorVersion(): string {
  const manifest = path.join(
    path.dirname(require.resolve('fingerprint-generator')),
    'package.json',
  );
  return (JSON.parse(readFileSync(manifest, 'utf8')) as { version: string }).version;
}

/** Name and version of the generator, as the fingerprint document records it. */
export const GENERATOR_ID = `fingerprint-generator@${generatorVersion()}`;

/**
 * Values no launch parameter changes: every persona on one host shows the
 * same ones, and only other hardware (a GPU, another amount of memory, a
 * sound card) changes them. Recorded in the document so that nobody takes
 * them for per-persona values (ADR 0009).
 */
export const HOST_BOUND = ['device_memory', 'webgl', 'fonts', 'audio_devices'] as const;

/** Screen bounds applied when the request names none: common desktop sizes. */
const DEFAULT_SCREEN_BOUNDS = {
  min_width: 1280,
  max_width: 2560,
  min_height: 720,
  max_height: 1600,
};

/** What generation needs to know about the engine it runs in. */
export interface GenerationFacts {
  /** Full version of the installed Chrome. */
  readonly browserVersion: string;
}

interface Generated {
  fingerprint: {
    navigator: { hardwareConcurrency: number; [key: string]: unknown };
    screen: { width: number; height: number; [key: string]: unknown };
    [key: string]: unknown;
  };
  headers: Record<string, string>;
}

let generator: FingerprintGenerator | undefined;

/**
 * Refuses a claim of another system than Linux: a Chrome persona is the
 * Linux its browser runs on, because Chrome's own workers, fonts and
 * rendering contradict any other claim (ADR 0009).
 *
 * @throws {EngineError} `invalid_request`.
 */
export function requireLinux(claimed: ClaimedOs): void {
  if (claimed !== 'linux') {
    throw new EngineError(
      'invalid_request',
      `the chromium engine runs on Linux and claims linux only, not ${claimed} (ADR 0009)`,
    );
  }
}

/**
 * A Chrome `User-Agent` of one major as the same browser's of another:
 * Chrome's reduced string names the major alone (`Chrome/155.0.0.0`), so the
 * version and this string are all that moves.
 *
 * @throws {EngineError} `invalid_request` when it is not a Chrome
 *   `User-Agent` of that major.
 */
export function chromeUserAgentOf(userAgent: string, from: number, to: number): string {
  const moved = userAgent.replace(`Chrome/${from}.0.0.0`, `Chrome/${to}.0.0.0`);
  if (!moved.includes(`Chrome/${to}.0.0.0`)) {
    throw new EngineError('invalid_request', `not a User-Agent of Chrome ${from}: ${userAgent}`);
  }
  return moved;
}

/**
 * Generates the fingerprint document of a persona (spec §6.1 step 3).
 *
 * The generator draws from `Math.random()` and takes no seed, so the draw
 * runs with `Math.random` replaced by a stream from the persona's seed: the
 * same seed, constraints and generator version give the same document, byte
 * for byte. The generator's idea of the browser version is never used: the
 * document carries the installed Chrome's.
 *
 * @throws {EngineError} `invalid_request` for another system than Linux and
 *   when no fingerprint satisfies the constraints; `browser_major_mismatch`.
 */
export function generateFingerprint(
  request: DeviceRequest,
  facts: GenerationFacts,
): FingerprintDocument {
  const major = majorOfVersion(facts.browserVersion);
  if (major === null) {
    throw new EngineError(
      'internal',
      `the installed browser has no version: ${facts.browserVersion}`,
    );
  }
  requireLinux(request.claimed_os);
  if (request.browser_major !== undefined && request.browser_major !== major) {
    throw new EngineError(
      'browser_major_mismatch',
      `the engine bundles Chrome ${major}, the request expects ${request.browser_major}`,
    );
  }
  const bounds = {
    min_width: request.screen?.min_width ?? DEFAULT_SCREEN_BOUNDS.min_width,
    max_width: request.screen?.max_width ?? DEFAULT_SCREEN_BOUNDS.max_width,
    min_height: request.screen?.min_height ?? DEFAULT_SCREEN_BOUNDS.min_height,
    max_height: request.screen?.max_height ?? DEFAULT_SCREEN_BOUNDS.max_height,
  };
  // The generator's own types describe more than is read here.
  let drawn: unknown;
  try {
    drawn = withSeededMathRandom(request.seed, 'fingerprint-generator', () => {
      generator ??= new FingerprintGenerator();
      return generator.getFingerprint({
        browsers: [{ name: 'chrome' }],
        operatingSystems: ['linux'],
        devices: ['desktop'],
        locales: [...request.languages],
        screen: {
          minWidth: bounds.min_width,
          maxWidth: bounds.max_width,
          minHeight: bounds.min_height,
          maxHeight: bounds.max_height,
        },
        strict: true,
      });
    });
  } catch (error) {
    throw new EngineError(
      'invalid_request',
      `no fingerprint satisfies the constraints: ${error instanceof Error ? error.message : String(error)}`,
      { cause: error },
    );
  }
  const generated = drawn as Generated;
  const { navigator, screen } = generated.fingerprint;
  return {
    schema: FINGERPRINT_SCHEMA,
    engine: 'chromium',
    generator: GENERATOR_ID,
    seed: request.seed,
    claimed_os: 'linux',
    browser_version: facts.browserVersion,
    user_agent: linuxChromeUserAgent(major),
    platform: 'Linux x86_64',
    languages: [...request.languages],
    native: {
      // A persona's display is an X display: one device pixel per CSS pixel
      // and 24 bits, whatever the generator drew.
      screen: { width: screen.width, height: screen.height, dpr: 1, color_depth: 24 },
      hardware_concurrency: Math.max(1, Math.min(256, Math.trunc(navigator.hardwareConcurrency))),
    },
    host_bound: [...HOST_BOUND],
    // A plain JSON copy: what is stored is what was generated.
    generated: JSON.parse(JSON.stringify(generated)) as Record<string, unknown>,
  };
}
