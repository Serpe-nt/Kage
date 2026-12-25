/**
 * The engine parity suite on the Firefox engine (docs/02-plan.md M5): real
 * Camoufox on its own X display, through a local authenticated proxy,
 * against the fixture site. It needs the pinned Camoufox build and Xvfb
 * (`just setup-camoufox`) and a user that is not root.
 */
import type { ClaimedOs } from '@kage/contract';
import type { EngineContext, FingerprintDocument } from '@kage/engine-core';
import { defineParitySuite, type DocumentReads } from '@kage/engine-core/testing';

import type { Page } from 'playwright-core';

import type { FirefoxContextParts } from './context.js';
import { createEngine, firefoxUserAgentOf, generatedOf } from './index.js';

/** The open tab of a context, and what the engine knows of the others (F280). */
const tabsOfContext = (context: EngineContext) =>
  context as unknown as { readonly page: Page; readonly parts: FirefoxContextParts };

/** The address the driver's own side of a tab shows; empty where it cannot say. */
function shown(kept: object): string {
  try {
    return (kept as { mainFrame(): { url(): string } }).mainFrame().url();
  } catch {
    return '';
  }
}

/**
 * The work area Firefox reports in place of the device's: its baseline
 * fingerprinting protection, on by default, gives the whole screen less a
 * fixed taskbar of the system (nsRFPService::GetSpoofedScreenAvailSize),
 * and Camoufox 156 applies it to the persona's screen as Firefox does to a
 * real one. Camoufox 152 showed the document's own work area instead.
 */
const BASELINE_TASKBAR: Readonly<Record<ClaimedOs, number>> = { windows: 48, macos: 76, linux: 0 };

/** What a page reads of a Firefox persona where its document fixes it. */
function documentReads(document: FingerprintDocument): DocumentReads {
  const { config } = generatedOf(document);
  const text = (key: string) => {
    const value = config[key];
    if (typeof value !== 'string') {
      throw new TypeError(`the document has no ${key}`);
    }
    return value;
  };
  const number = (key: string) => {
    const value = config[key];
    if (typeof value !== 'number') {
      throw new TypeError(`the document has no ${key}`);
    }
    return value;
  };
  return {
    user_agent: text('navigator.userAgent'),
    platform: text('navigator.platform'),
    oscpu: text('navigator.oscpu'),
    app_version: text('navigator.appVersion'),
    hardware_concurrency: number('navigator.hardwareConcurrency'),
    screen: {
      width: number('screen.width'),
      height: number('screen.height'),
      avail_width: number('screen.width'),
      avail_height: number('screen.height') - BASELINE_TASKBAR[document.claimed_os],
      color_depth: number('screen.colorDepth'),
    },
    webgl: { vendor: text('webGl:vendor'), renderer: text('webGl:renderer') },
  };
}

/** The persona's document as the previous Firefox major made it: the same device, an older browser. */
function olderDocument(document: FingerprintDocument): FingerprintDocument {
  const major = Number(document.browser_version.split('.')[0]);
  const userAgent = firefoxUserAgentOf(document.user_agent, major, major - 1);
  const generated = generatedOf(document);
  return {
    ...document,
    browser_version: `${String(major - 1)}.0.1`,
    user_agent: userAgent,
    generated: {
      ...generated,
      config: { ...generated.config, 'navigator.userAgent': userAgent },
    },
  };
}

defineParitySuite({
  // Its driver gives only the wire's `304` of a revalidated page (F178).
  keptHeadsFile: 'kept-heads.json',
  name: 'firefox',
  // A Camoufox persona claims Windows or macOS (spec §6.1); Windows is the
  // larger share and the claim the plan asks to be proven.
  claimedOs: 'windows',
  browserMajor: 156,
  createEngine,
  // It tells the page of a focus, and gives it no keys (measured with nobody driving it, too).
  tabReturns: false,
  // Firefox draws the whole document from the browser side: the page sees nothing.
  fullPageSideEffects: [],
  // Firefox encodes PNG and JPEG only.
  webpScreenshot: 'image/png',
  // What a stock Firefox 152 and 156 say, measured with no driver at all.
  // The 156 build ships Firefox's own default; the launch plan sets it as
  // well, so that a build that changes it is still answered this way.
  autoplayPolicy: { mediaelement: 'allowed-muted', audiocontext: 'disallowed' },
  netErrors: {
    tunnel: 'NS_ERROR_PROXY_FORBIDDEN',
    deadProxy: 'NS_ERROR_PROXY_CONNECTION_REFUSED',
    // The capture names such a redirect and its Location (F242).
    invalidRedirect: null,
  },
  documentReads,
  olderDocument,
  // Firefox's own cookie behaviour (5) partitions it.
  thirdPartyStoragePartitioned: true,
  // The driver's own list names every tab, those whose site has not answered too (F280).
  tabsOf: (context) => {
    const { page, parts } = tabsOfContext(context);
    const others = parts.otherTabs(page) ?? [];
    return Promise.resolve([page.url(), ...others.map((tab) => shown(tab.kept))]);
  },
  // The driver's own press, which the page takes for a person's.
  opensAnother: async (context, url) => {
    const { page } = tabsOfContext(context);
    await page.evaluate(
      `addEventListener('click', () => { open(${JSON.stringify(url)}, '_blank', 'noopener'); }, { once: true, capture: true })`,
    );
    await page.mouse.click(2, 2);
  },
});
