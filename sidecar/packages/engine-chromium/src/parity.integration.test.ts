/**
 * The engine parity suite on the Chromium engine (docs/02-plan.md M5): the
 * same contract, capture and behavior tests the Firefox engine runs. What
 * only Chrome does is in `engine.integration.test.ts`.
 */
import type { EngineContext } from '@kage/engine-core';
import { defineParitySuite } from '@kage/engine-core/testing';
import type { CDPSession } from 'patchright';

import { createEngine } from './index.js';

const partsOf = (context: EngineContext) =>
  (context as unknown as { parts: { browserSession: CDPSession } }).parts;

defineParitySuite({
  name: 'chromium',
  claimedOs: 'linux',
  browserMajor: 155,
  createEngine,
  tabReturns: true,
  // Capturing beyond the viewport lays the page out at its full height once.
  fullPageSideEffects: ['resize'],
  webpScreenshot: 'image/webp',
  // Chrome has no navigator.getAutoplayPolicy().
  autoplayPolicy: null,
  netErrors: {
    tunnel: 'ERR_TUNNEL_CONNECTION_FAILED',
    deadProxy: 'ERR_PROXY_CONNECTION_FAILED',
    // The debugger hears no answer of such a redirect (F242).
    invalidRedirect: 'ERR_INVALID_REDIRECT',
  },
  // The driver's default switches turned ThirdPartyStoragePartitioning off
  // (found in the Camoufox 156 milestone); the engine starts Chrome with
  // its own (ADR 0014), and a frame of another site sees none of its
  // site's first-party storage, as in a Chrome nobody configured.
  thirdPartyStoragePartitioned: true,
  // The browser process names every tab, those whose site has not answered too (F280).
  tabsOf: async (context) => {
    const { browserSession } = partsOf(context);
    const { targetInfos } = await browserSession.send('Target.getTargets');
    return targetInfos.filter((target) => target.type === 'page').map((target) => target.url);
  },
  // A script the debugger runs as after a press.
  opensAnother: async (context, url) => {
    const { session } = (context as unknown as { tab: { session: CDPSession } }).tab;
    await session.send('Runtime.evaluate', {
      expression: `window.open(${JSON.stringify(url)}, '_blank', 'noopener')`,
      userGesture: true,
    });
  },
});
