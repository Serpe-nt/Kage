/**
 * A processor count the card rule does not know (F303): the launcher's data
 * has none today, so its draw is given one here.
 */
import type { GeneratePersonaRequest } from '@kage/contract';
import { silentLog, type FingerprintDocument } from '@kage/engine-core';
import { beforeAll, describe, expect, it, vi } from 'vitest';

import {
  FirefoxEngine,
  detectHost,
  generatedOf,
  knowsProcessors,
  type HostFacts,
} from './index.js';

/** What the launcher's draw is given in place of its own count; `null` leaves it. */
const given = vi.hoisted(() => ({ processors: null as number | null }));

vi.mock('camoufox-js/dist/fingerprints.js', async (original) => {
  const launcher = await original<{
    generateFingerprint: (...options: unknown[]) => { navigator: Record<string, unknown> };
  }>();
  return {
    ...launcher,
    generateFingerprint: (...options: unknown[]) => {
      const drawn = launcher.generateFingerprint(...options);
      return given.processors === null
        ? drawn
        : { ...drawn, navigator: { ...drawn.navigator, hardwareConcurrency: given.processors } };
    },
  };
});

describe('a processor count the card rule does not know (F303)', () => {
  let host: HostFacts;

  beforeAll(async () => {
    host = await detectHost();
  });

  it('never fails a persona, draws from every card, and is logged', async () => {
    const warn = vi.fn();
    const engine = new FirefoxEngine(
      {
        personasDir: '/nowhere',
        allowCrossOsClaims: false,
        gl: 'llvmpipe',
        selftestPages: [],
        log: { ...silentLog, warn },
      },
      host,
    );
    const generate = async (n: number, processors: number | null) => {
      given.processors = processors;
      const request: GeneratePersonaRequest = {
        seed: n.toString(16).padStart(64, '0'),
        claimed_os: 'macos',
        languages: ['de-DE', 'de'],
        generator: 'camoufox-js',
      };
      const { fingerprint } = await engine.generatePersona(request);
      const document = fingerprint as FingerprintDocument;
      const { config } = generatedOf(document);
      return { count: document.native.hardware_concurrency, card: config['webGl:renderer'] };
    };

    expect(knowsProcessors('macos', 13)).toBe(false);
    const cards = new Set<unknown>();
    for (let n = 0; n < 200; n += 1) {
      const { count, card } = await generate(n, 13);
      expect(count).toBe(13);
      cards.add(card);
    }
    // All four of the launcher's table for a Mac.
    expect(cards.size).toBe(4);
    expect(warn).toHaveBeenCalledTimes(200);
    expect(warn).toHaveBeenLastCalledWith(
      { claimed_os: 'macos', hardware_concurrency: 13 },
      expect.stringContaining('no computer Kage knows has this many processors'),
    );
    // One it knows is not logged.
    warn.mockClear();
    await generate(0, null);
    expect(warn).not.toHaveBeenCalled();
    await engine.close();
  }, 60_000);
});
