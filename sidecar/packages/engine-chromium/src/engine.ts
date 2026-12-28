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
  browserProcessOf,
  checkBodies,
  majorOfVersion,
  moveToVersion,
  DisplayPool,
  parseFingerprint,
  registerBrowserSelectors,
  summarize,
  type Engine,
  type EngineContext,
  type EngineOptions,
  type EngineStatus,
  type VirtualDisplay,
  makeDownloadDir,
} from '@kage/engine-core';
import { chromium, selectors, type BrowserContext, type Page } from 'patchright';

import { BrowserProcess } from './browser-process.js';
import { ChromiumContext, type ChromiumTab } from './context.js';
import { CutHeads } from './cut-heads.js';
import { endCrashedFrames, endWithBrowser, endWithCrash, orBrowserEnd } from './driver-crash.js';
import { driverClasses, handleDriverPromise, handleDriverPromiseEarly } from './driver-promise.js';
import { chromeUserAgentOf, generateFingerprint, requireLinux } from './fingerprint.js';
import type { HostFacts } from './host.js';
import { DRIVER_SWITCHES_LEFT_OUT, cpuListOf, launchPlan } from './launch-plan.js';
import { PageReader } from './page-reader.js';
import { prepareProfile } from './profile.js';
import { TabTargets, closeTab } from './tab-targets.js';

/** The wrapper that starts Chrome under the persona's CPU affinity mask. */
export const CHROME_WRAPPER = fileURLToPath(new URL('../bin/chrome-affinity.sh', import.meta.url));

/** What the wrapper exits with where another browser still runs on the profile. */
const PROFILE_IN_USE = 75;

/** How long Chrome may take to start. */
const LAUNCH_TIMEOUT_MS = 60_000;

/** How long it may take after that to open its first tab, as Firefox may. */
const FIRST_TAB_LIMIT_MS = 20_000;

/** How long a browser that did not become ready may take to close, before it is ended. */
const GIVE_UP_MS = 5_000;

// For the whole process, before the first browser.
await registerBrowserSelectors(selectors);

/** Closes a browser that did not become ready; one that does not close is ended. */
async function giveUp(browser: BrowserContext): Promise<void> {
  let timer: NodeJS.Timeout | undefined;
  try {
    const process = browserProcessOf(browser);
    timer = setTimeout(() => {
      process.kill().catch(() => undefined);
    }, GIVE_UP_MS);
  } catch {
    // It is gone already, or never was.
  }
  await browser.close().catch(() => undefined);
  clearTimeout(timer);
}

/**
 * Makes a tab the persona's, before its first navigation so that every
 * document of it gets all of this: the engine's own debugger session on it
 * (log entries and the protocol of responses are read from the browser
 * process and are invisible to pages) and the reader's world. A browser's
 * first page (F64) and the fresh tab of a later request (F96) are made
 * alike.
 */
async function prepareTab(browser: BrowserContext, page: Page): Promise<ChromiumTab> {
  handleDriverPromise(page);
  const session = await browser.newCDPSession(page);
  endWithCrash(session, page);
  const { targetInfo } = await session.send('Target.getTargetInfo');
  await session.send('Log.enable');
  await session.send('Network.enable');
  const reader = await PageReader.attach(session);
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
      if (request.generator !== null) {
        throw new EngineError(
          'invalid_request',
          'the chromium engine has one generator: `generator` is for firefox',
        );
      }
      const document = generateFingerprint(request, { browserVersion: this.host.chromeVersion });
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
    requireLinux(document.claimed_os);
    const installed = majorOfVersion(this.host.chromeVersion);
    if (majorOfVersion(document.browser_version) !== installed) {
      throw new EngineError(
        'browser_major_mismatch',
        `the fingerprint was generated for Chrome ${document.browser_version}, the engine runs ${this.host.chromeVersion}: move it with POST /v1/personas/upgrade first`,
      );
    }
    const plan = launchPlan(document, request, { cpus: this.host.cpus, gl: this.options.gl });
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
        // The server alone answers the container's stop. The driver would close
        // the browser at the signal too, and takes the server's own close for a
        // second one, at which it kills the browser: the profile is then not
        // written to its end, and its lock stays (F515).
        handleSIGINT: false,
        handleSIGTERM: false,
        handleSIGHUP: false,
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
          KAGE_PROFILE: path.resolve(paths.userData),
          ...(this.options.audioServer === undefined
            ? {}
            : { PULSE_SERVER: this.options.audioServer }),
          ...plan.env,
        },
      });
      browser = await started.orEnd(launch);
      started.readyWithin(FIRST_TAB_LIMIT_MS);
      const heads = new CutHeads();
      gone = boundMessages(
        browser,
        request.persona_id,
        this.options.log,
        this.options.messageLimits,
        (message) => {
          heads.heard(message);
        },
      );
      const owner = browser.browser();
      if (owner === null) {
        throw new Error('the driver gave no browser for the persistent context');
      }
      const browserSession = await started.orEnd(owner.newBrowserCDPSession());
      endWithBrowser(browserSession, browser);
      const targets = await started.orEnd(TabTargets.of(browserSession));
      const version = await started.orEnd(browserSession.send('Browser.getVersion'));
      // The tab the browser begins with has the keyboard focus in its address
      // bar, and keeps it there as the driver loads a page: that page heard no
      // key before a click (F64). A tab the driver opens has it in the page,
      // so the first page is such a tab, made the persona's before its first
      // navigation and before any site is asked for; the fresh tab of a later
      // request is made the same way (F96). It is there before the start's
      // tab goes: a window whose last tab closes closes itself.
      const persistent = browser;
      const makeTab = (page: Page) => prepareTab(persistent, page);
      const launched = browser.pages();
      const first = await started.orEnd(browser.newPage());
      endCrashedFrames(first);
      const tab = await started.orEnd(makeTab(first));
      for (const blank of launched) {
        const close = () => blank.close();
        if (!(await started.orEnd(closeTab(close, close)))) {
          throw new Error('the tab the browser began with did not close');
        }
      }
      const applied: AppliedIdentity = {
        claimed_os: document.claimed_os,
        user_agent: version.userAgent,
        screen: document.native.screen,
        timezone: request.timezone,
        languages: [...request.languages],
        hardware_concurrency: plan.cpus.length,
        gl: plan.gl,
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
        { persona_id: request.persona_id, display: display.name, cpus: cpuListOf(plan) },
        'context opened',
      );
      return context;
    } catch (error) {
      if (browser === null) {
        // Given up before the driver was done: a browser it starts after all is nobody's.
        launch?.then((late) => late.close()).catch(() => undefined);
      }
      if (browser !== null) {
        await giveUp(browser);
      }
      await rm(downloadDir, { recursive: true, force: true }).catch(() => undefined);
      await release();
      if (started.exitCode === PROFILE_IN_USE) {
        throw new EngineError(
          'browser_launch_failed',
          'Chrome did not start: another browser still runs on this profile',
        );
      }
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
