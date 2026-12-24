import { rm } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import type {
  AppliedIdentity,
  GeneratePersonaRequest,
  GeneratePersonaResponse,
  OpenContextRequest,
  UpgradePersonaRequest,
  UpgradePersonaResponse,
} from '@kage/contract';
import {
  EngineError,
  boundMessages,
  checkBodies,
  majorOfVersion,
  moveToVersion,
  DisplayPool,
  parseFingerprint,
  summarize,
  type Engine,
  type EngineContext,
  type EngineOptions,
  type EngineStatus,
  type VirtualDisplay,
  makeDownloadDir,
} from '@kage/engine-core';
import { chromium, type BrowserContext, type Page } from 'patchright';

import { BrowserProcess } from './browser-process.js';
import { ChromiumContext, type ChromiumTab } from './context.js';
import { endCrashedFrames, endWithBrowser, endWithCrash, orBrowserEnd } from './driver-crash.js';
import { driverClasses, handleDriverPromise, handleDriverPromiseEarly } from './driver-promise.js';
import {
  buildInjection,
  chromeUserAgentOf,
  generateFingerprint,
  type Injection,
} from './fingerprint.js';
import type { HostFacts } from './host.js';
import { DRIVER_SWITCHES_LEFT_OUT, cpuListOf, launchPlan } from './launch-plan.js';
import { PageReader } from './page-reader.js';
import { prepareProfile } from './profile.js';
import { TabTargets } from './tab-targets.js';

/** The wrapper that starts Chrome under the persona's CPU affinity mask. */
export const CHROME_WRAPPER = fileURLToPath(new URL('../bin/chrome-affinity.sh', import.meta.url));

/** How long Chrome may take to start. */
const LAUNCH_TIMEOUT_MS = 60_000;

/**
 * Makes a tab the persona's, before its first navigation so that every
 * document of it gets all of this: the engine's own debugger session on it
 * (log entries and the protocol of responses are read from the browser
 * process and are invisible to pages), the reader's world, and the
 * fingerprint's `User-Agent` and script where the plan injects them. The
 * tab a browser begins with and the fresh tab of a later request (F96) are
 * made alike.
 */
async function prepareTab(
  browser: BrowserContext,
  page: Page,
  injection: Injection | null,
): Promise<ChromiumTab> {
  handleDriverPromise(page);
  const session = await browser.newCDPSession(page);
  endWithCrash(session, page);
  const { targetInfo } = await session.send('Target.getTargetInfo');
  await session.send('Log.enable');
  await session.send('Network.enable');
  const reader = await PageReader.attach(session);
  if (injection !== null) {
    await session.send('Emulation.setUserAgentOverride', injection.userAgentOverride);
    await session.send('Page.enable');
    await session.send('Page.addScriptToEvaluateOnNewDocument', { source: injection.script });
  }
  return { page, targetId: targetInfo.targetId, session, reader };
}

/**
 * The Chromium engine: patchright driving the real, installed Chrome, one
 * browser process per persona context (spec §10.3).
 *
 * What it does on purpose, following patchright's guidance and ADR 0009:
 * no user agent through driver options, no init script through the driver
 * (it would switch the HTTP cache off), no route, nothing that needs the
 * `Runtime` or `Console` debugger domains, no read of a page through the
 * driver (it marks every evaluation as a user gesture; see
 * `page-reader.ts`), headful on the persona's own X display, Chrome's
 * sandbox on, and Chrome started with the switches Kage names and no other
 * default of the driver's (`launch-plan.ts`, ADR 0014).
 */
export class ChromiumEngine implements Engine {
  readonly name = 'chromium' as const;
  private readonly displays = new DisplayPool();
  private readonly open = new Set<EngineContext>();

  constructor(
    private readonly options: EngineOptions,
    private readonly host: HostFacts,
  ) {}

  status(): EngineStatus {
    return { browserVersion: this.host.chromeVersion };
  }

  generatePersona(request: GeneratePersonaRequest): Promise<GeneratePersonaResponse> {
    try {
      if (request.generator !== undefined) {
        throw new EngineError(
          'invalid_request',
          'the chromium engine has one generator: `generator` is for firefox',
        );
      }
      const document = generateFingerprint(request, {
        browserVersion: this.host.chromeVersion,
        allowCrossOsClaims: this.options.allowCrossOsClaims,
      });
      return Promise.resolve({ fingerprint: document, summary: summarize(document) });
    } catch (error) {
      return Promise.reject(error instanceof Error ? error : new Error(String(error)));
    }
  }

  upgradePersona(request: UpgradePersonaRequest): Promise<UpgradePersonaResponse> {
    try {
      const stored = parseFingerprint(request.fingerprint);
      if (stored.engine !== 'chromium') {
        throw new EngineError(
          'invalid_request',
          `a ${stored.engine} fingerprint is not moved by the chromium engine`,
        );
      }
      const { document, upgraded } = moveToVersion(
        stored,
        this.host.chromeVersion,
        chromeUserAgentOf,
      );
      return Promise.resolve({ fingerprint: document, summary: summarize(document), upgraded });
    } catch (error) {
      return Promise.reject(error instanceof Error ? error : new Error(String(error)));
    }
  }

  async openContext(request: OpenContextRequest): Promise<EngineContext> {
    const document = parseFingerprint(request.fingerprint);
    if (document.engine !== 'chromium') {
      throw new EngineError(
        'invalid_request',
        `a ${document.engine} fingerprint cannot open a chromium context`,
      );
    }
    if (document.claimed_os !== 'linux' && !this.options.allowCrossOsClaims) {
      throw new EngineError(
        'cross_os_claim_disabled',
        `the chromium engine claims linux only; this fingerprint claims ${document.claimed_os} (ADR 0009)`,
      );
    }
    const installed = majorOfVersion(this.host.chromeVersion);
    if (majorOfVersion(document.browser_version) !== installed) {
      throw new EngineError(
        'browser_major_mismatch',
        `the fingerprint was generated for Chrome ${document.browser_version}, the engine runs ${this.host.chromeVersion}: move it with POST /v1/personas/upgrade first`,
      );
    }
    const plan = launchPlan(document, request, { cpus: this.host.cpus, gl: this.options.gl });
    const injection: Injection | null = plan.inject === 'window' ? buildInjection(document) : null;
    const profileDir = path.join(this.options.personasDir, ...request.profile_dir.split('/'));
    const paths = await prepareProfile(profileDir, plan.preferences);

    let displayNumber: number | null = null;
    let display: VirtualDisplay | null = null;
    let launch: Promise<BrowserContext> | null = null;
    let browser: BrowserContext | null = null;
    let gone: (() => Promise<unknown>) | null = null;
    const downloadDir = await makeDownloadDir();
    // Until the browser is ready, everything asked of it ends with its process (F285).
    const started = new BrowserProcess(`--user-data-dir=${path.resolve(paths.userData)}`);
    const release = async () => {
      await gone?.();
      await display?.stop();
      if (displayNumber !== null) {
        this.displays.release(displayNumber);
      }
    };
    try {
      ({ number: displayNumber, display } = await this.displays.start(plan.display, {
        layout: plan.layout,
        workArea: plan.workArea,
      }));
      // Before the browser's first tab, which the driver prepares as it opens (F280).
      handleDriverPromiseEarly();
      checkBodies(driverClasses().Response);
      launch = chromium.launchPersistentContext(paths.userData, {
        // The real Chrome of the image (the driver's `chrome` channel),
        // started through a wrapper that only sets the CPU affinity mask.
        executablePath: CHROME_WRAPPER,
        headless: false,
        // No viewport override: the window is the persona's screen.
        viewport: null,
        chromiumSandbox: true,
        timeout: LAUNCH_TIMEOUT_MS,
        downloadsPath: downloadDir,
        // The driver's defaults Kage leaves to Chrome (ADR 0014); Kage's own come with the plan.
        ignoreDefaultArgs: [...DRIVER_SWITCHES_LEFT_OUT],
        args: [...plan.args],
        proxy: plan.proxy,
        ...(plan.geolocation === null ? {} : { geolocation: plan.geolocation }),
        // The browser's whole environment. Nothing of the sidecar's own
        // (its token least of all) reaches the browser process.
        env: {
          PATH: process.env['PATH'] ?? '/usr/local/bin:/usr/bin:/bin',
          HOME: paths.home,
          XDG_CONFIG_HOME: path.join(paths.home, '.config'),
          XDG_CACHE_HOME: path.join(paths.home, '.cache'),
          DISPLAY: display.name,
          KAGE_CHROME: this.host.chromePath,
          KAGE_CPU_LIST: cpuListOf(plan),
          ...(this.options.audioServer === undefined
            ? {}
            : { PULSE_SERVER: this.options.audioServer }),
          ...plan.env,
        },
      });
      browser = await started.orEnd(launch);
      gone = boundMessages(
        browser,
        request.persona_id,
        this.options.log,
        this.options.messageLimits,
      );
      const owner = browser.browser();
      if (owner === null) {
        throw new Error('the driver gave no browser for the persistent context');
      }
      const browserSession = await started.orEnd(owner.newBrowserCDPSession());
      endWithBrowser(browserSession, browser);
      const targets = await started.orEnd(TabTargets.of(browserSession));
      const version = await started.orEnd(browserSession.send('Browser.getVersion'));
      // The tab the browser began with, made the persona's before its first
      // navigation; the fresh tab of a later request is made the same way
      // (F96).
      const persistent = browser;
      const makeTab = (page: Page) => prepareTab(persistent, page, injection);
      const first = browser.pages()[0] ?? (await started.orEnd(browser.newPage()));
      endCrashedFrames(first);
      const tab = await started.orEnd(makeTab(first));
      const applied: AppliedIdentity = {
        claimed_os: document.claimed_os,
        user_agent: injection === null ? version.userAgent : injection.userAgentOverride.userAgent,
        screen: document.native.screen,
        timezone: request.timezone,
        languages: [...request.languages],
        hardware_concurrency: plan.cpus.length,
        gl: plan.gl,
        inject: plan.inject,
        script_sha256: injection?.sha256 ?? null,
      };
      const context: EngineContext = new ChromiumContext({
        context: browser,
        tab,
        openTab: () => orBrowserEnd(persistent, persistent.newPage().then(makeTab)),
        browserSession,
        targets,
        browserVersion: version.product.replace(/^[^/]*\//, ''),
        applied,
        personaSeed: document.seed,
        display: display.name,
        windowOrigin: { x: plan.window.x, y: plan.window.y },
        selftestPages: this.options.selftestPages,
        downloadDir,
        log: this.options.log,
        release: async () => {
          this.open.delete(context);
          await release();
        },
      });
      this.open.add(context);
      this.options.log.info(
        {
          persona_id: request.persona_id,
          display: display.name,
          cpus: cpuListOf(plan),
          inject: plan.inject,
        },
        'context opened',
      );
      return context;
    } catch (error) {
      if (browser === null) {
        // Given up before the driver was done: a browser it starts after all is nobody's.
        launch?.then((late) => late.close()).catch(() => undefined);
      }
      await browser?.close().catch(() => undefined);
      await rm(downloadDir, { recursive: true, force: true }).catch(() => undefined);
      await release();
      if (error instanceof EngineError) {
        throw error;
      }
      // The proxy password is part of the launch options; the driver's
      // message may quote them, so only its first line is kept.
      const reason = (error instanceof Error ? error.message : String(error)).split('\n')[0] ?? '';
      throw new EngineError('browser_launch_failed', `Chrome did not start: ${reason}`, {
        cause: error,
      });
    } finally {
      started.release();
    }
  }

  async close(): Promise<void> {
    await Promise.all([...this.open].map((context) => context.close()));
  }
}
