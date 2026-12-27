import { setTimeout as pause } from 'node:timers/promises';

import type {
  AppliedIdentity,
  ConsoleLevel,
  Cookie,
  ExportStateRequest,
  ExportStateResponse,
  FlowEvent,
  FlowRequest,
  ImportStateRequest,
  ImportStateResponse,
  NavigateRequest,
  NavigationError,
  PageResult,
  PdfOptions,
  RedirectHop,
  ScreenshotFormat,
  ScreenshotOptions,
  SelftestPage,
  SelftestRequest,
  SelftestResponse,
  SideEffect,
} from '@kage/contract';
import {
  ConsoleLog,
  Downloads,
  KeyCounts,
  PageSession,
  PrintUnavailable,
  ScreenshotUnavailable,
  X11Input,
  FileWindow,
  InputBesideFileWindow,
  type InputDevice,
  addressKey,
  cancelById,
  savedFile,
  toBrowserCookieParam,
  type BrowserCookie,
  type DriverDownload,
  type DriverPage,
  type DriverResponse,
  type DriverTab,
  type EngineContext,
  type EngineLog,
  type GivenUp,
  type OperationEnv,
  type Point,
  type ReadBody,
  type SessionDriver,
  type ShownHead,
} from '@kage/engine-core';
import type { BrowserContext, CDPSession, Page } from 'patchright';

import { DocumentRequests } from './document-requests.js';
import { judgeOf, TOLD_WITHIN_MS } from './key-ear.js';
import { addressesOf, listedCookie, withWholePaths } from './listed-cookie.js';
import { pageWithReader, type PageReader } from './page-reader.js';
import { pictureOf } from './picture-size.js';
import { SentBodies } from './sent-bodies.js';
import { closeTab, type TabTargets } from './tab-targets.js';

/** Paper sizes in inches, as the print command takes them. */
const PAPER = { a4: { width: 8.27, height: 11.69 }, letter: { width: 8.5, height: 11 } } as const;

const PROXY_ERRORS =
  /ERR_(PROXY_[A-Z_]+|TUNNEL_CONNECTION_FAILED|NO_SUPPORTED_PROXIES|MANDATORY_PROXY_CONFIGURATION_FAILED)/;

const LOG_LEVELS: Readonly<Record<string, ConsoleLevel>> = {
  error: 'error',
  warning: 'warning',
  info: 'info',
  verbose: 'verbose',
};

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

/**
 * How long the stop of a load that failed waits for the page Chrome shows in
 * place of the document, and how often it looks (F261): far longer than the
 * session waits for the stop, for a machine so loaded that the page is late.
 */
const ERROR_PAGE_WAIT_MS = 30_000;
/** How long the next step after a load that failed waits for that page. */
const ERROR_PAGE_SETTLE_MS = 2000;
const ERROR_PAGE_LOOK_MS = 50;

/**
 * Waits until the tab shows Chrome's own page for the load that failed
 * (F261, {@link DocumentRequests.failureShown}).
 *
 * @returns whether the page came; `false` where it did not within `limitMs`
 *   or the tab was closed.
 */
export async function errorPageCame(
  shown: () => boolean,
  isClosed: () => boolean,
  limitMs: number,
  wait: (ms: number) => Promise<unknown> = (ms) => pause(ms, undefined, { ref: false }),
): Promise<boolean> {
  for (let waited = 0; waited <= limitMs && !isClosed(); waited += ERROR_PAGE_LOOK_MS) {
    if (shown()) {
      return true;
    }
    await wait(ERROR_PAGE_LOOK_MS);
  }
  return false;
}

/** Chrome's own answer that it did not do what it was asked. A tab that closed or crashed gives none. */
const REFUSED = /Protocol error \(Page\.(?:getLayoutMetrics|captureScreenshot|printToPDF)\): .+/;

/** The answer of `asked`; Chrome's refusal is thrown as `unavailable` names it (F634). */
async function unlessRefused<T>(
  asked: () => Promise<T>,
  unavailable: (why: string) => Error,
): Promise<T> {
  try {
    return await asked();
  } catch (error) {
    const refusal = error instanceof Error ? REFUSED.exec(error.message) : null;
    if (refusal === null) {
      throw error;
    }
    throw unavailable(refusal[0]);
  }
}

/** What Chrome answers for a screenshot of a page that has no frame to give. */
const NO_FRAME = 'Unable to capture screenshot';
/** How long a screenshot waits for the page's first frame, and how often it asks. */
const SCREENSHOT_WAIT_MS = 2000;
const SCREENSHOT_RETRY_MS = 100;

/**
 * Takes a screenshot, and while Chrome answers that it cannot (the page
 * has drawn no frame yet: a new document on a slow machine, for half a
 * second and more) asks again, for at most `limitMs`. Any other failure
 * is thrown at once.
 */
export async function captureWhenDrawn<T>(
  capture: () => Promise<T>,
  limitMs = SCREENSHOT_WAIT_MS,
  wait: (ms: number) => Promise<void> = sleep,
): Promise<T> {
  for (let waited = 0; ; waited += SCREENSHOT_RETRY_MS) {
    try {
      return await capture();
    } catch (error) {
      if (waited >= limitMs || !(error instanceof Error) || !error.message.includes(NO_FRAME)) {
        throw error;
      }
      await wait(SCREENSHOT_RETRY_MS);
    }
  }
}

/**
 * Turns what the driver threw for a navigation into the contract's error.
 * The browser's own error name (`net::ERR_...`) decides: a proxy failure is
 * not the target's failure, and Kage treats the two differently.
 */
export function classifyNavigationError(error: unknown): NavigationError {
  const message = (error instanceof Error ? error.message : String(error)).split('\n')[0] ?? '';
  const net = /net::(ERR_[A-Z_]+)/.exec(message)?.[1] ?? null;
  if (error instanceof Error && error.name === 'TimeoutError') {
    return { code: 'timeout', message, net_error: net };
  }
  if (net !== null && PROXY_ERRORS.test(net)) {
    return { code: 'proxy_failed', message, net_error: net };
  }
  if (
    net === 'ERR_ABORTED' ||
    /download is starting|page (was )?closed|target closed|has been closed/i.test(message)
  ) {
    return { code: 'aborted', message, net_error: net };
  }
  return { code: 'navigation_failed', message, net_error: net };
}

/**
 * The address of the history entry before the open one, read from the
 * browser process (`Page.getNavigationHistory`, which the driver's own way
 * back reads too); `null` when the tab holds none. No page can see it.
 */
async function entryBefore(session: CDPSession): Promise<string | null> {
  const history = await session.send('Page.getNavigationHistory');
  return history.entries[history.currentIndex - 1]?.url ?? null;
}

/**
 * One tab of a context, made the persona's before its first navigation:
 * the driver's page, the engine's own debugger session on it (log entries,
 * screenshots, PDFs, cookies, the history) and the reader of its documents.
 */
export interface ChromiumTab {
  readonly page: Page;
  /** Its name in the browser process. */
  readonly targetId: string;
  readonly session: CDPSession;
  /** Reads the page over that session, so that no read is the driver's. */
  readonly reader: PageReader;
}

/** What the engine hands over when a context is open. */
export interface ChromiumContextParts {
  readonly context: BrowserContext;
  /** The tab the browser began with. */
  readonly tab: ChromiumTab;
  /** Opens another tab of the same window and makes it the persona's: a fresh tab for a request (F96). */
  readonly openTab: () => Promise<ChromiumTab>;
  /** A debugger session on the browser: the whole cookie jar. */
  readonly browserSession: CDPSession;
  /** Every tab of the browser, those the driver has not reported included. */
  readonly targets: TabTargets;
  readonly browserVersion: string;
  readonly applied: AppliedIdentity;
  /** The persona's seed: its motor profile derives from it. */
  readonly personaSeed: string;
  /** Name of the context's own X display. */
  readonly display: string;
  /** Where the browser window sits on that display. */
  readonly windowOrigin: Point;
  readonly selftestPages: readonly SelftestPage[];
  /** The directory the browser saves files into, its own (F225). */
  readonly downloadDir: string;
  readonly log: EngineLog;
  /** Stops the display and releases what the context held. */
  readonly release: () => Promise<void>;
}

/**
 * One open persona context on real Chrome.
 *
 * What a navigation, a flow or a self-test does is the shared session of
 * engine-core; this class supplies what only Chrome can: its error names,
 * its debugger commands for screenshots, PDFs and cookies, its own log, and
 * a page whose reads never go through the driver (spec §10.2).
 */
export class ChromiumContext implements EngineContext, SessionDriver {
  /**
   * Chrome answers no read of a tab between two documents until the next
   * one comes: its reads go to the document the tab will show (QA round
   * four, flow-01).
   */
  readonly readsWaitForCommit = true;
  /** Chrome holds the first paint of a new document, as it does for everybody (ADR 0014, F421). */
  readonly holdsFirstPaint = true;
  /** Chrome's questions and its window for a passkey are no target and no window of the display's (F636, F637). */
  readonly overPageUntold = true;
  /** Chrome reads an answer with `no-store` only as the page's script does (F543). */
  readonly unreadUntold = true;
  /** Chrome shows the colours to choose from over the page (F544). */
  readonly pickerTakesKeys = true;
  readonly browserVersion: string;
  readonly applied: AppliedIdentity;
  readonly console = new ConsoleLog();
  /** Which keys the open page was given (F357). */
  readonly ear = new KeyCounts(
    () => [{ evaluate: (expression) => this.tab.reader.evaluate(expression) }],
    {
      judge: judgeOf,
      toldWithinMs: TOLD_WITHIN_MS,
    },
  );
  private readonly protocols = new Map<string, string>();
  private readonly pageSession: PageSession;
  /** The open tab; replaced by {@link ChromiumContext.freshPage}. */
  private tab: ChromiumTab;
  private driverPage: DriverPage;
  /** The open tab's latest document request, as its debugger saw it (F167). */
  private requests = new DocumentRequests();
  /** The open tab's documents as the site sent them (F565), and whether the request asks for them. */
  private sent: SentBodies;
  private wantsSent = false;
  private closed = false;
  /** Whether the browser ended, by itself or as it was closed (F336). */
  browserEnded = false;
  /** The tabs that did not close, and were given up (F261). */
  private readonly givenUp = new WeakSet<Page>();
  private wornBy: string | null = null;
  /** Whether {@link ChromiumContext.freshPage} is opening a tab: its report is no page's (F184). */
  private opening = false;
  /** When Chrome told of each tab and window a page opened, those that are gone included (F357). */
  private readonly came: number[] = [];

  /** The files the browser saves (F225). */
  readonly downloads: Downloads;

  constructor(private readonly parts: ChromiumContextParts) {
    this.downloads = new Downloads(parts.log, {
      directory: parts.downloadDir,
      cancel: (id) => cancelById(parts.context, id),
    });
    // From every tab, the open one and those pages opened.
    parts.context.on('download', (download) => {
      this.downloads.began(savedFile(download));
    });
    this.browserVersion = parts.browserVersion;
    this.applied = parts.applied;
    this.tab = parts.tab;
    this.sent = this.sentBodies(parts.tab);
    this.driverPage = this.adopt(parts.tab);
    // Before the session's own: what that does as it hears of one finds it counted.
    parts.targets.onOpened(() => {
      if (!this.opening) {
        this.came.push(performance.now());
      }
    });
    this.pageSession = new PageSession({
      driver: this,
      personaSeed: parts.personaSeed,
      selftestPages: parts.selftestPages,
      log: parts.log,
    });
    // A browser that ends of itself takes the context along: the next
    // request gets another (F146).
    parts.context.on('close', () => {
      this.browserEnded = true;
      if (!this.closed && this.wornBy === null) {
        this.wornBy = 'the browser ended';
        parts.log.warn({}, this.wornBy);
      }
    });
  }

  /** The open tab as the session drives it. */
  get page(): DriverPage {
    return this.driverPage;
  }

  /**
   * Makes a tab the one this context drives: the driver navigates and
   * waits for load states; every read of the page is the reader's, because
   * the driver's grants user activation; the browser's own log entries and
   * the protocol of responses come over the tab's debugger session.
   */
  private adopt(tab: ChromiumTab): DriverPage {
    // Entries the browser itself logs (failed loads, security and
    // deprecation messages). This is not the console API: reading that
    // needs a debugger domain pages can detect.
    tab.session.on('Log.entryAdded', (event) => {
      this.console.add({
        level: LOG_LEVELS[event.entry.level] ?? 'info',
        source: event.entry.source,
        text: event.entry.text,
        url: event.entry.url ?? null,
      });
    });
    // The main frame's document requests and the redirects they were
    // answered with, which Chrome does not all hand the driver (F167).
    const requests = new DocumentRequests();
    this.requests = requests;
    // Who listens for a file the browser saves: the driver's own event, and
    // the answer the debugger saw where the driver hears of none (F120).
    const saving = new Set<(download: DriverDownload) => void>();
    tab.session
      .send('Page.getFrameTree')
      .then((tree) => {
        requests.knowMainFrame(tree.frameTree.frame.id);
      })
      .catch(() => undefined);
    tab.session.on('Network.requestWillBeSent', (event) => {
      requests.requested(event);
    });
    // From the driver, which hears of a page as it comes: a question to the
    // page waits for its process, under load for seconds (F261).
    tab.page.on('framenavigated', (frame) => {
      if (frame === tab.page.mainFrame()) {
        requests.shows(frame.url());
      }
    });
    tab.session.on('Network.loadingFailed', (event) => {
      requests.failed(event);
    });
    tab.session.on('Network.responseReceivedExtraInfo', (event) => {
      requests.seen(event);
    });
    tab.session.on('Network.responseReceived', (event) => {
      requests.answered(event);
      if (requests.savesFile(event)) {
        for (const listener of saving) {
          listener({ url: () => event.response.url });
        }
      }
      if (event.type === 'Document' && event.response.protocol !== undefined) {
        if (this.protocols.size > 200) {
          this.protocols.clear();
        }
        this.protocols.set(addressKey(event.response.url), event.response.protocol);
      }
    });
    const page = pageWithReader(tab.page, tab.reader, () => entryBefore(tab.session));
    const on = ((event: string, listener: (value: never) => void) => {
      if (event === 'download') {
        saving.add(listener as (download: DriverDownload) => void);
      }
      return (page.on as (event: string, listener: (value: never) => void) => unknown)(
        event,
        listener,
      );
    }) as DriverPage['on'];
    const goto: DriverPage['goto'] = (url, options) =>
      page.goto(url, options).catch((thrown: unknown) => {
        throw requests.notSaved(thrown);
      });
    return { ...page, on, goto };
  }

  /** The documents of a tab as they were sent, told of by the tab's own debugger session. */
  private sentBodies(tab: ChromiumTab): SentBodies {
    const sent = new SentBodies(this.parts.browserSession, tab.targetId);
    tab.session.on('Network.requestWillBeSent', (event) => {
      sent.asked(event);
    });
    tab.session.on('Network.responseReceived', (event) => {
      sent.answered(event);
    });
    tab.session.on('Network.dataReceived', (event) => {
      sent.received(event);
    });
    tab.session.on('Network.loadingFinished', (event) => {
      sent.finished(event);
    });
    tab.session.on('Network.loadingFailed', (event) => {
      sent.failed(event);
    });
    return sent;
  }

  /** Has the open tab's documents kept as they are sent where the request asks for a raw body. */
  private wantSent(wanted: boolean): Promise<void> {
    this.wantsSent = wanted;
    return this.sent.want(wanted);
  }

  /** As {@link SentBodies.read}: the responses the session hands back are the driver's own. */
  boundedBody(
    response: DriverResponse,
    _limit: number,
    signal?: AbortSignal,
  ): Promise<ReadBody | null> {
    return this.sent.read(response, signal);
  }

  /**
   * Replaces the open tab by a fresh one of the same window (F96). The new
   * tab is there before the old one goes: a window whose last tab closes
   * closes itself.
   */
  async freshPage(): Promise<void> {
    this.opening = true;
    const next = await this.parts.openTab().finally(() => {
      this.opening = false;
    });
    const previous = this.tab;
    this.tab = next;
    const before = this.sent;
    this.sent = this.sentBodies(next);
    this.driverPage = this.adopt(next);
    await Promise.all([before.want(false), this.sent.want(this.wantsSent)]);
    await this.closeTabs([previous.targetId], [previous.page]);
    await previous.session.detach().catch(() => undefined);
  }

  /**
   * The context's tabs besides the open one: tabs a page opened (F184). One
   * that was given up is of no request any more, and one the driver reports
   * only as it closes is none, though the driver still lists it then: the
   * persona goes back from nothing (F338).
   */
  otherTabs(): readonly Page[] {
    return this.parts.context
      .pages()
      .filter((page) => page !== this.tab.page && !this.givenUp.has(page) && !page.isClosed());
  }

  /** Closes them, and those the driver has not reported (F280): all the browser has besides the open one. */
  async closeOtherTabs(): Promise<void> {
    if (this.opening) {
      // The fresh tab is among them, and not known yet. Who opens it closes
      // the others once it is there.
      return;
    }
    await this.closeTabs(this.parts.targets.besides(this.tab.targetId), this.otherTabs());
  }

  /**
   * Closes tabs, and gives up those that stay: the browser is replaced then
   * (F261).
   *
   * @param ids the tabs, as the browser process names them.
   * @param pages those of them the driver has reported.
   */
  private async closeTabs(ids: readonly string[], pages: readonly Page[]): Promise<void> {
    const { targets, log } = this.parts;
    const stays = (url: string) => {
      this.wornBy = 'a tab did not close';
      log.warn({ url }, this.wornBy);
    };
    const gone = await Promise.all(
      ids.map(async (id) => {
        const url = targets.urlOf(id);
        const closed = await targets.close(id);
        if (!closed) {
          stays(url);
        }
        return closed;
      }),
    );
    await Promise.all(
      pages.map(async (page) => {
        // Every tab the browser process told of is gone, and this one is
        // open all the same: one it did not tell of. The driver closes it.
        if (gone.every(Boolean) && !page.isClosed()) {
          const close = () => page.close();
          if (!(await closeTab(close, close))) {
            stays(page.url());
          }
        }
        if (!page.isClosed()) {
          this.givenUp.add(page);
        }
      }),
    );
  }

  /**
   * Why the browser is to be replaced: a tab that did not close stays open,
   * with its page, until it is (F261), and a browser that ended of itself
   * serves no other request (F146); a file it does not give up is written on
   * until then (F225).
   */
  get worn(): string | null {
    return this.wornBy ?? this.downloads.worn;
  }

  /** Activates the open tab in its window, as a click on the tab does (F184). */
  async front(): Promise<void> {
    await this.tab.page.bringToFront();
  }

  /**
   * Chrome shows a tab a page uses again by its name in front of the page,
   * and neither the browser process nor the page tells of it (F531): the
   * driver has every page say that it has the focus.
   */
  mayBeBehind(): boolean {
    return this.parts.targets.besides(this.tab.targetId).length > 0;
  }

  /**
   * Chrome's print preview, which a page opens with `window.print()` (F579).
   * The page behind it stands still. It has the keys, and Escape closes it:
   * the page hears `afterprint` and the key come up, as of a person. A window
   * the page opened may have one that holds the page up too: the persona goes
   * there for it, and comes back.
   */
  readonly dialog = {
    name: "Chrome's print preview",
    open: () => this.held() !== null,
    onStill: (listener: () => void) => {
      let told: string | null = null;
      this.parts.targets.onPreview(() => {
        const held = this.held();
        if (held !== null && held.preview !== told) {
          told = held.preview;
          this.came.push(performance.now());
          listener();
        }
      });
    },
    goTo: async () => {
      const held = this.held();
      if (held !== null && held.tab !== this.tab.targetId) {
        this.away = true;
        // It may close by itself on the way.
        await this.parts.targets.activate(held.tab).catch(() => undefined);
      }
    },
    comeBack: async () => {
      if (this.away) {
        this.away = false;
        await this.front();
      }
    },
    giveKeys: async () => {
      // A tab that opened meanwhile, or the way back from one, may have changed what is in front.
      await this.dialog.goTo();
      return this.held() !== null;
    },
    takeKeys: () => Promise.resolve(),
  };

  /** Whether the persona is at a window the page opened, for the print preview there. */
  private away = false;

  private held() {
    return this.parts.targets.previewHolding(this.tab.targetId);
  }

  /** Not while the print preview has them: the page behind it is not asked, and answers nothing. */
  keys(): Promise<boolean> {
    return Promise.resolve(!this.dialog.open());
  }

  /**
   * How many tabs, windows and print previews a page opened so far. Chrome loses a key it is
   * given as it opens one, and tells of it up to some 80 ms later (F357).
   */
  comings(): number {
    return this.came.length;
  }

  cameAt(nth: number): number | undefined {
    return this.came[nth];
  }

  onOpenedTab(listener: (pending: boolean, tab?: DriverTab) => void): void {
    this.parts.context.on('page', (page) => {
      if (!this.opening && page !== this.tab.page) {
        listener(false, page);
      }
    });
    this.parts.targets.onOpened(() => {
      if (!this.opening) {
        listener(true);
      }
    });
  }

  classifyError(thrown: unknown): NavigationError {
    return classifyNavigationError(thrown);
  }

  unansweredRedirects(): RedirectHop[] {
    return this.requests.unanswered();
  }

  /**
   * The kept page Chrome shows where it revalidated it and the network
   * answered `304`: its status and head as the debugger announced them
   * (F178). For every other document the wire's field lines in the order
   * the site sent them, where the debugger quoted the head's text (HTTP/1);
   * the driver's own are the same lines sorted by name (browser-04).
   */
  shownHead(response: DriverResponse): Promise<ShownHead | null> {
    const url = response.url();
    return Promise.resolve(
      this.requests.revalidated(url) ?? this.requests.asSent(url, response.status()),
    );
  }

  replacedStatus(url: string): number | null {
    return this.requests.replacedStatus(url);
  }

  /** The wire's `304` Chrome broke the load off at, having kept no page for it (class-02). */
  unshownAnswer(url: string): ShownHead | null {
    return this.requests.notModified(url);
  }

  gaveUpAt(): GivenUp | null {
    return this.requests.gaveUpAt;
  }

  brokeOff(): boolean {
    return this.requests.brokenOff;
  }

  /**
   * After a navigation failed on the network, Chrome replaces the page by
   * its error page a moment later. A navigation started before that has
   * happened is interrupted by it, so the next caller would fail for the
   * previous caller's error. This waits until the error page is there.
   */
  async settleAfterFailure(error: NavigationError): Promise<void> {
    if (error.net_error === null || error.code === 'aborted') {
      return;
    }
    await this.showsFailure(ERROR_PAGE_SETTLE_MS);
  }

  /** Waits until the open tab shows Chrome's own page for its latest load, which failed. */
  private showsFailure(limitMs: number): Promise<boolean> {
    // The tab of now, and its requests.
    const { tab, requests } = this;
    return errorPageCame(
      () => requests.failureShown(),
      () => tab.page.isClosed(),
      limitMs,
    );
  }

  /**
   * `WebContents::Stop`, which is what Chrome's own Stop button calls. On
   * Chrome's error page it also ends the reloads Chrome makes of it by
   * itself, until the next error page comes: so the one on its way is
   * waited for first, and nothing is stopped where it does not come (F261).
   */
  async stopLoading(failed: boolean): Promise<void> {
    // The tab of now: a stop that comes late stops no other.
    const { session } = this.tab;
    if (!failed || (await this.showsFailure(ERROR_PAGE_WAIT_MS))) {
      await session.send('Page.stopLoading');
    }
  }

  /** @throws ScreenshotUnavailable where Chrome refuses. */
  screenshot(options: ScreenshotOptions): ReturnType<SessionDriver['screenshot']> {
    return unlessRefused(
      () => this.picture(options),
      (why) => new ScreenshotUnavailable(why),
    );
  }

  private async picture(options: ScreenshotOptions): Promise<{
    data: Buffer;
    sideEffects: SideEffect[];
    format: ScreenshotFormat;
    cut?: string;
  }> {
    const image =
      options.format === 'png'
        ? { format: options.format }
        : { format: options.format, quality: options.quality ?? 80 };
    // The tab open as the picture is asked for, however long it takes: a
    // tab that replaced it meanwhile is another request's (the review of
    // #116).
    const { session } = this.tab;
    if (!options.full_page) {
      // The viewport as it is: nothing in the page changes or fires.
      const shot = await captureWhenDrawn(() => session.send('Page.captureScreenshot', image));
      return { data: Buffer.from(shot.data, 'base64'), sideEffects: [], format: options.format };
    }
    const metrics = await session.send('Page.getLayoutMetrics');
    const size = {
      width: Math.ceil(metrics.cssContentSize.width),
      height: Math.ceil(metrics.cssContentSize.height),
    };
    // Past its limits Chrome draws something else than the page, and says nothing (F578).
    const kept = pictureOf(size, options.format, this.applied.screen.dpr);
    const whole = kept.width === size.width && kept.height === size.height;
    const shot = await captureWhenDrawn(() =>
      session.send('Page.captureScreenshot', {
        ...image,
        captureBeyondViewport: true,
        clip: { x: 0, y: 0, ...kept, scale: 1 },
      }),
    );
    // Capturing beyond the viewport fires resize in the page, once or twice.
    return {
      data: Buffer.from(shot.data, 'base64'),
      sideEffects: ['resize'],
      format: options.format,
      ...(whole
        ? {}
        : {
            cut: `the page is ${size.width} by ${size.height} pixels, more than Chrome draws in one picture: it holds its first ${kept.width} by ${kept.height}`,
          }),
    };
  }

  async pdf(options: PdfOptions): Promise<{ data: Buffer; sideEffects: SideEffect[] }> {
    const paper = PAPER[options.format ?? 'a4'];
    // The tab open as the print is asked for (the review of #116).
    const { session } = this.tab;
    const printed = await unlessRefused(
      () =>
        session.send('Page.printToPDF', {
          landscape: options.landscape ?? false,
          printBackground: options.print_background ?? true,
          paperWidth: paper.width,
          paperHeight: paper.height,
          transferMode: 'ReturnAsBase64',
        }),
      (why) => new PrintUnavailable(why, true),
    );
    return {
      data: Buffer.from(printed.data, 'base64'),
      sideEffects: ['beforeprint', 'afterprint'],
    };
  }

  protocolOf(response: DriverResponse): Promise<string | null> {
    return Promise.resolve(this.protocols.get(addressKey(response.url())) ?? null);
  }

  async cookies(origin: string): Promise<BrowserCookie[]> {
    const { cookies } = await this.parts.browserSession.send('Storage.getCookies');
    const { hostname } = new URL(origin);
    const near = cookies.filter(({ domain }) =>
      `.${hostname}`.endsWith(`.${domain.replace(/^\./, '')}`),
    );
    const urls = addressesOf(near);
    if (urls.length === 0) {
      return near.map(listedCookie);
    }
    const { cookies: sent } = await this.tab.session.send('Network.getCookies', { urls });
    return withWholePaths(near, sent).map(listedCookie);
  }

  async setCookie(cookie: Cookie, ended: Cookie | null): Promise<boolean> {
    // Two commands, between which a request may go out: Kage asks for this
    // of Firefox only.
    if (ended !== null) {
      await this.tab.session.send('Network.setCookie', toBrowserCookieParam(ended));
    }
    const result = await this.tab.session.send('Network.setCookie', toBrowserCookieParam(cookie));
    return result.success;
  }

  windowOrigin(outer: { readonly width: number; readonly height: number }): Point {
    // Below the desktop's bar, but not while the page has the whole screen.
    const { width, height } = this.applied.screen;
    return outer.width === width && outer.height === height
      ? { x: 0, y: 0 }
      : this.parts.windowOrigin;
  }

  async openInput(): Promise<InputDevice> {
    const { display, log } = this.parts;
    const window = await FileWindow.on(display);
    try {
      // Chrome composes a dead key with the letter after it, as on a desktop.
      const input = await X11Input.open(display, { deadKeys: true, log });
      return new InputBesideFileWindow(input, window);
    } catch (error) {
      window.close();
      throw error;
    }
  }

  async navigate(request: NavigateRequest, env: OperationEnv): Promise<PageResult> {
    await this.wantSent(request.capture.raw);
    return this.pageSession.navigate(request, env);
  }

  async flow(
    request: FlowRequest,
    env: OperationEnv,
    emit: (event: FlowEvent) => void,
  ): Promise<void> {
    await this.wantSent(
      request.capture.raw ||
        request.actions.some((step) => step.action === 'extract' && step.capture.raw),
    );
    return this.pageSession.flow(request, env, emit);
  }

  exportState(request: ExportStateRequest): Promise<ExportStateResponse> {
    return this.pageSession.exportState(request);
  }

  importState(request: ImportStateRequest): Promise<ImportStateResponse> {
    return this.pageSession.importState(request);
  }

  selftest(request: SelftestRequest, env: OperationEnv): Promise<SelftestResponse> {
    return this.pageSession.selftest(request, env);
  }

  async close(): Promise<void> {
    if (this.closed) {
      return;
    }
    this.closed = true;
    this.browserEnded = true;
    try {
      await this.pageSession.close();
      // Closing the context ends the browser the way a person quits it:
      // cookies and storage are flushed to the profile.
      await this.parts.context.close();
    } catch (error) {
      this.parts.log.warn({ err: error }, 'closing the browser failed');
    } finally {
      // The driver removes its own directory with the browser; what was
      // still being written is gone with it.
      await this.downloads.close();
      await this.parts.release();
    }
  }
}
