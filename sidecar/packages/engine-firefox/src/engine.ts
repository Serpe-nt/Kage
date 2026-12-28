import { mkdir, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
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
  DisplayPool,
  EngineError,
  KeptHeads,
  Turns,
  boundMessages,
  browserProcessOf,
  checkBodies,
  majorOfVersion,
  parseFingerprint,
  registerBrowserSelectors,
  summarize,
  type DriverResponses,
  type Engine,
  type EngineContext,
  type EngineOptions,
  type EngineStatus,
  type VirtualDisplay,
  WindowFocus,
  makeDownloadDir,
} from '@kage/engine-core';
import { firefox, selectors, type BrowserContext } from 'playwright-core';

import { BODY_LIMITS, BoundedBodies, TURN_HOLD_MS } from './bounded-body.js';
import { BodyGuard, DoubtedSites } from './body-guard.js';
import { FirefoxContext } from './context.js';
import { generateFingerprint, knowsProcessors, upgradeFingerprint } from './fingerprint.js';
import { DEFAULT_FPGEN_MODEL_DIR } from './fpgen-model.js';
import type { HostFacts } from './host.js';
import { cpuListOf, launchPlan } from './launch-plan.js';
import { OfficialGenerator } from './official-generator.js';
import { onTabOpened, otherTabs } from './other-tabs.js';
import { PRINTED_FILE, dropPrintDir, makePrintDir, printDirName } from './print-dir.js';
import { keepBeforeUpgrade } from './upgrade.js';

/** The wrapper that starts the browser under the persona's CPU affinity mask. */
export const CAMOUFOX_WRAPPER = fileURLToPath(
  new URL('../bin/camoufox-affinity.sh', import.meta.url),
);

/** The class of the driver's own side of its responses, as far as its bundle has it. */
export function driverResponses(): DriverResponses | undefined {
  const bundle = createRequire(import.meta.url)('playwright-core/lib/coreBundle') as {
    server?: { Response?: DriverResponses };
  };
  return bundle.server?.Response;
}

// For the whole process, before the first browser.
await registerBrowserSelectors(selectors);

/** How long the browser may take to open its first tab, as for every later one. */
const OPEN_LIMIT_MS = 20_000;

/** What `work` gives, or an error where it takes longer than `limitMs`. */
async function inTime<T>(work: Promise<T>, limitMs: number, otherwise: string): Promise<T> {
  let timer: NodeJS.Timeout | undefined;
  const over = new Promise<never>((_, reject) => {
    timer = setTimeout(() => {
      reject(new Error(`${otherwise} in ${String(limitMs)} ms`));
    }, limitMs);
  });
  return Promise.race([work, over]).finally(() => {
    clearTimeout(timer);
  });
}

/** How long the browser may take to start. */
const LAUNCH_TIMEOUT_MS = 90_000;

/** Directories of one persona below its profile directory. */
export interface ProfilePaths {
  /** The Firefox profile: cookies, storage, history, cache. */
  readonly userData: string;
  /** `HOME` of the browser process. */
  readonly home: string;
  /** The directory with the persona's fontconfig file. */
  readonly fontconfig: string;
  /** The heads of the pages the browser keeps, as the engine noted them (F178). */
  readonly keptHeads: string;
  /** A note of the build the profile last started under: the checksum of its `omni.ja`. */
  readonly build: string;
}

/** Where Firefox keeps the compiled scripts of its own code, below its profile. */
const STARTUP_CACHE = 'startupCache';

/** Where the parts of a persona's profile live. */
export function profilePaths(profileDir: string): ProfilePaths {
  const home = path.join(profileDir, 'home');
  return {
    userData: path.join(profileDir, 'user-data'),
    home,
    fontconfig: path.join(home, 'fontconfig'),
    keptHeads: path.join(profileDir, 'kept-heads.json'),
    build: path.join(profileDir, 'omni.sha256'),
  };
}

/**
 * Makes a profile fit for the build it is about to start under (ADR 0010,
 * ADR 0021).
 *
 * Firefox keeps the compiled scripts of its own code in the profile and
 * trusts that cache for as long as the build's version and place are the
 * same. Kage's changes of the driver alter its scripts and neither of the
 * two, so a profile that last started under another archive goes on running
 * scripts that are no longer there: measured for `TargetRegistry.js`, on
 * every open. The profile therefore remembers the archive it last started
 * under, and its cache is removed when that is not the one the engine runs.
 * The note lies beside the Firefox profile: Firefox clears what it does not
 * know out of the cache (measured). Firefox builds the cache anew; nothing
 * else in the profile depends on it.
 *
 * @returns whether a cache was removed.
 */
export async function matchProfileToBuild(
  paths: ProfilePaths,
  omniSha256: string,
): Promise<boolean> {
  const last = await readFile(paths.build, 'utf8').then(
    (text) => text.trim(),
    () => null,
  );
  if (last === omniSha256) {
    return false;
  }
  const cache = path.join(paths.userData, STARTUP_CACHE);
  const cached = await stat(cache).then(
    () => true,
    () => false,
  );
  await rm(cache, { recursive: true, force: true });
  await writeFile(paths.build, `${omniSha256}\n`, { mode: 0o600 });
  return cached;
}

/**
 * The Firefox engine: Camoufox, a Firefox whose fingerprint is set inside
 * the browser, driven through its own playwright-core, one browser process
 * per persona context on the persona's own X display (spec §10.3).
 *
 * The launcher (camoufox-js) supplies the real-device fingerprints and the
 * tables that go with them; how a browser is started from a persisted
 * fingerprint is this engine's own, so that it is the same every time.
 * Input is never the driver's: the shared behavior engine uses the
 * display's mouse and keyboard, and the build's own `humanize` stays off.
 */
export class FirefoxEngine implements Engine {
  readonly name = 'firefox' as const;
  private readonly displays = new DisplayPool();
  private readonly open = new Set<EngineContext>();
  private official: Promise<OfficialGenerator> | null = null;
  /** By which every browser of the sidecar is asked for bodies. */
  private readonly bodyTurns = new Turns(BODY_LIMITS.together, TURN_HOLD_MS);
  private readonly doubted = new DoubtedSites();

  /**
   * @param modelDir where the second generator's model is unpacked.
   */
  constructor(
    private readonly options: EngineOptions,
    private readonly host: HostFacts,
    private readonly modelDir: string = DEFAULT_FPGEN_MODEL_DIR,
  ) {}

  /**
   * The second generator, loaded once: when the engine starts if the
   * operator set it, else with the first request that asks for it (a
   * persona it made is replaced by one it makes, whatever the setting says).
   *
   * @throws {EngineError} `browser_launch_failed` without its pinned model;
   *   the next call looks again.
   */
  officialGenerator(): Promise<OfficialGenerator> {
    this.official ??= OfficialGenerator.load(this.modelDir).catch((error: unknown) => {
      this.official = null;
      throw error;
    });
    return this.official;
  }

  status(): EngineStatus {
    return { browserVersion: this.host.version };
  }

  async generatePersona(request: GeneratePersonaRequest): Promise<GeneratePersonaResponse> {
    if (request.generator === null) {
      throw new EngineError(
        'invalid_request',
        'the firefox engine has two generators: `generator` names one',
      );
    }
    const document =
      request.generator === 'camoufox'
        ? (await this.officialGenerator()).generate(request, this.host)
        : generateFingerprint(request, this.host);
    const { claimed_os, native } = document;
    if (!knowsProcessors(claimed_os, native.hardware_concurrency)) {
      this.options.log.warn(
        { claimed_os, hardware_concurrency: native.hardware_concurrency },
        'no computer Kage knows has this many processors: the graphics card was drawn without looking at them',
      );
    }
    return { fingerprint: document, summary: summarize(document) };
  }

  upgradePersona(request: UpgradePersonaRequest): Promise<UpgradePersonaResponse> {
    try {
      const { document, upgraded } = upgradeFingerprint(
        parseFingerprint(request.fingerprint),
        this.host.version,
      );
      return Promise.resolve({ fingerprint: document, summary: summarize(document), upgraded });
    } catch (error) {
      return Promise.reject(error instanceof Error ? error : new Error(String(error)));
    }
  }

  async openContext(request: OpenContextRequest): Promise<EngineContext> {
    const document = parseFingerprint(request.fingerprint);
    if (document.engine !== 'firefox') {
      throw new EngineError(
        'invalid_request',
        `a ${document.engine} fingerprint cannot open a firefox context`,
      );
    }
    if (majorOfVersion(document.browser_version) !== majorOfVersion(this.host.version)) {
      throw new EngineError(
        'browser_major_mismatch',
        `the fingerprint is of Firefox ${document.browser_version}, the engine runs ${this.host.version}: move it with POST /v1/personas/upgrade first`,
      );
    }
    const profileDir = path.join(this.options.personasDir, ...request.profile_dir.split('/'));
    const paths = profilePaths(profileDir);
    const printDir = printDirName();
    const plan = launchPlan(document, request, this.host, path.join(printDir, PRINTED_FILE));
    // The first start under a newer Firefox moves the profile for good: the
    // profile as it was is kept first, or the browser does not start.
    const kept = await keepBeforeUpgrade({
      personasDir: this.options.personasDir,
      personaId: request.persona_id,
      profileDir,
      relativeProfileDir: request.profile_dir,
      userData: paths.userData,
      hostVersion: this.host.version,
      now: new Date(),
    }).catch((error: unknown) => {
      throw new EngineError(
        'browser_launch_failed',
        `the profile could not be kept before its first start under Firefox ${this.host.version}: ${error instanceof Error ? error.message : String(error)}`,
        { cause: error },
      );
    });
    if (kept !== null) {
      this.options.log.info(
        { persona_id: request.persona_id, kept },
        'the profile starts under a newer Firefox: the profile as it was is kept',
      );
    }
    for (const directory of [paths.userData, paths.fontconfig]) {
      await mkdir(directory, { recursive: true, mode: 0o700 });
    }
    // Where a browser printed before F262: nothing of a page stays there.
    await rm(path.join(paths.home, 'print'), { recursive: true, force: true });
    await writeFile(path.join(paths.fontconfig, 'fonts.conf'), plan.fontconfig, { mode: 0o600 });
    if (await matchProfileToBuild(paths, this.host.omniSha256)) {
      this.options.log.info(
        { persona_id: request.persona_id },
        'the profile last started under another build: its startup cache was removed',
      );
    }

    let displayNumber: number | null = null;
    let display: VirtualDisplay | null = null;
    let browser: BrowserContext | null = null;
    let gone: (() => Promise<unknown>) | null = null;
    let guard: BodyGuard | null = null;
    let windows: WindowFocus | null = null;
    const downloadDir = await makeDownloadDir();
    const release = async () => {
      await Promise.all([gone?.(), guard?.gone()]);
      await display?.stop();
      if (displayNumber !== null) {
        this.displays.release(displayNumber);
      }
    };
    try {
      await makePrintDir(printDir);
      ({ number: displayNumber, display } = await this.displays.start(plan.display, {
        layout: plan.layout,
        menuBar: plan.menuBar,
      }));
      checkBodies(driverResponses());
      // The display says that it has a desktop, so Firefox relies on one to
      // give its windows the keyboard focus, and no longer takes the window
      // under the pointer for the one that has it. One that had it only
      // some time after it was shown never told its input method, which then
      // composed no dead key: every window has it as it is shown, the
      // browser's first one too.
      windows = new WindowFocus(display.name, this.options.log);
      await windows.watch();
      browser = await firefox.launchPersistentContext(paths.userData, {
        executablePath: CAMOUFOX_WRAPPER,
        headless: false,
        // No viewport override: the window is the plan's.
        viewport: null,
        timeout: LAUNCH_TIMEOUT_MS,
        downloadsPath: downloadDir,
        // The server alone answers the container's stop. The driver would close
        // the browser at the signal too, and takes the server's own close for a
        // second one, at which it kills the browser: the profile is then not
        // written to its end (F515). A lock left behind keeps no Firefox out:
        // it goes by a lock of the kernel's, which ends with its process.
        handleSIGINT: false,
        handleSIGTERM: false,
        handleSIGHUP: false,
        firefoxUserPrefs: { ...plan.preferences },
        proxy: plan.proxy,
        // The browser's whole environment. Nothing of the sidecar's own
        // (its token least of all) reaches the browser process.
        env: {
          PATH: process.env['PATH'] ?? '/usr/local/bin:/usr/bin:/bin',
          HOME: paths.home,
          XDG_CONFIG_HOME: path.join(paths.home, '.config'),
          XDG_CACHE_HOME: path.join(paths.home, '.cache'),
          // Firefox makes a print's file here as the print begins, and
          // renames it into the same directory when it is complete.
          TMPDIR: printDir,
          DISPLAY: display.name,
          FONTCONFIG_PATH: paths.fontconfig,
          KAGE_CAMOUFOX: this.host.binary,
          KAGE_CPU_LIST: cpuListOf(plan),
          ...(this.options.audioServer === undefined
            ? {}
            : { PULSE_SERVER: this.options.audioServer }),
          ...plan.configEnv,
        },
      });
      guard = new BodyGuard({
        process: browserProcessOf(browser),
        personaId: request.persona_id,
        log: this.options.log,
      });
      const bodies = new BoundedBodies({
        cacheEntries: path.join(paths.userData, 'cache2', 'entries'),
        turns: this.bodyTurns,
        guard,
        doubted: this.doubted,
        log: this.options.log,
      });
      gone = boundMessages(
        browser,
        request.persona_id,
        this.options.log,
        this.options.messageLimits,
        (message) => {
          bodies.heard(message);
        },
      );
      // The window the browser starts with has the keyboard focus in its
      // address bar, not in its page: a page loaded there never has the
      // focus, where a person's does (Firefox puts it in the page when an
      // address is entered, or given on its command line). A tab the driver
      // opens has it in the page, so the first page is such a tab, opened
      // before any site is asked for (F282).
      const launched = browser.pages();
      const first = async (opened: BrowserContext) => {
        const tab = await opened.newPage();
        for (const blank of launched) {
          await blank.close();
        }
        return tab;
      };
      const page = await inTime(first(browser), OPEN_LIMIT_MS, 'it did not open its first tab');
      // The window is the open tab's from now on: the context raises it and
      // gives it the focus again as a window manager would (F271, F281).
      // At its best: a window that went, or none shown, never fails the launch.
      await windows.activate(2000);
      const applied: AppliedIdentity = {
        claimed_os: document.claimed_os,
        user_agent: document.user_agent,
        screen: document.native.screen,
        timezone: request.timezone,
        languages: [...request.languages],
        hardware_concurrency: document.native.hardware_concurrency,
        // Pixels are Mesa's; the strings a page reads are the fingerprint's.
        gl: 'llvmpipe',
      };
      const tabsOf = browser;
      const context: EngineContext = new FirefoxContext({
        context: browser,
        page,
        keptHeads: KeptHeads.parse(await readFile(paths.keptHeads, 'utf8').catch(() => null)),
        keptHeadsPath: paths.keptHeads,
        cacheEntries: path.join(paths.userData, 'cache2', 'entries'),
        bodies,
        browserVersion: this.host.version,
        applied,
        personaSeed: document.seed,
        display: display.name,
        menuBar: plan.menuBar,
        windows,
        printDir,
        paper: plan.paper,
        otherTabs: (page) => otherTabs(tabsOf, page),
        onTabOpened: (listener) => onTabOpened(tabsOf, listener),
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
      windows?.end();
      await browser?.close().catch(() => undefined);
      await rm(downloadDir, { recursive: true, force: true }).catch(() => undefined);
      await dropPrintDir(printDir).catch(() => undefined);
      await release();
      if (error instanceof EngineError) {
        throw error;
      }
      // The proxy password is part of the launch options; the driver's
      // message may quote them, so only its first line is kept.
      const reason = (error instanceof Error ? error.message : String(error)).split('\n')[0] ?? '';
      throw new EngineError('browser_launch_failed', `Camoufox did not start: ${reason}`, {
        cause: error,
      });
    }
  }

  async close(): Promise<void> {
    await Promise.all([...this.open].map((context) => context.close()));
  }
}
