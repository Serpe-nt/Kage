import { rename, writeFile } from 'node:fs/promises';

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
  PaperFormat,
  PdfOptions,
  ScreenshotOptions,
  SelftestPage,
  SelftestRequest,
  SelftestResponse,
  SideEffect,
} from '@kage/contract';
import {
  ConsoleLog,
  Downloads,
  GatedInput,
  KeyCounts,
  PageSession,
  PrintUnavailable,
  ScreenshotUnavailable,
  X11Input,
  outsideRequest,
  cancelById,
  savedFile,
  toBrowserCookieParam,
  type BrowserCookie,
  EngineError,
  type DriverPage,
  type DriverResponse,
  type DriverTab,
  type EngineContext,
  type EngineLog,
  type InputDevice,
  type OperationEnv,
  type Point,
  type KeptHeads,
  type SessionDriver,
  type ShownHead,
  type WindowFocus,
} from '@kage/engine-core';
import type { BrowserContext, Page, Response } from 'playwright-core';

import { keptBody as readKeptBody } from './cache-entry.js';
import { cookieNameForDriver, cookieNameFromDriver } from './cookie-names.js';
import { keptTab, type OtherTab } from './other-tabs.js';
import type { PageProcesses } from './page-processes.js';
import { letGoOfError, letGoOfMessage, readInPage } from './page-reads.js';
import { PdfPrinter, ignoredPdfOptions, pressPrint } from './pdf-printer.js';
import { READ_DOCUMENT_SIZE, isTooLarge, pictureOf, type PictureSize } from './picture-size.js';
import { PRINT_DIR_LIMIT_BYTES, dropPrintDir, printDirBytes } from './print-dir.js';
import { SentOrder } from './sent-order.js';
import { PrintWatch, endsWithin } from './print-watch.js';

/** How long the page of a window that just opened is given to take the focus, and how often it is asked. */
const SETTLE_LIMIT_MS = 500;
const SETTLE_REST_MS = 10;
/** The same for another that opened with it, once one has had the focus. */
const SETTLE_MORE_MS = 100;

/**
 * How often in a row, and how far apart, the page has the focus before the
 * keys that print it go out beside a window a page opened: for longer than
 * such a window's page takes to claim it.
 */
const KEYS_LOOKS = 4;
const KEYS_REST_MS = 50;

const PROXY_ERRORS = /NS_ERROR_(PROXY_[A-Z_]+|UNKNOWN_PROXY_HOST)/;

const CONSOLE_LEVELS: Readonly<Record<string, ConsoleLevel>> = {
  error: 'error',
  assert: 'error',
  warning: 'warning',
  info: 'info',
  log: 'info',
  debug: 'verbose',
  trace: 'verbose',
};

/** How the browser names the protocol of a response, in the short form Chrome uses. */
const PROTOCOLS: Readonly<Record<string, string>> = {
  'HTTP/1.0': 'http/1.0',
  'HTTP/1.1': 'http/1.1',
  'HTTP/2.0': 'h2',
  'HTTP/3.0': 'h3',
};

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

/**
 * Turns what the driver threw for a navigation into the contract's error.
 * Firefox names its network errors `NS_ERROR_…`; where it shows its own
 * error page instead, the driver only says that the navigation was
 * interrupted, and no name is known.
 */
export function classifyNavigationError(error: unknown): NavigationError {
  const message = (error instanceof Error ? error.message : String(error)).split('\n')[0] ?? '';
  const net = /\b(NS_(?:ERROR|BINDING)_[A-Z_]+)\b/.exec(message)?.[1] ?? null;
  if (error instanceof Error && error.name === 'TimeoutError') {
    return { code: 'timeout', message, net_error: net };
  }
  if (net !== null && PROXY_ERRORS.test(net)) {
    return { code: 'proxy_failed', message, net_error: net };
  }
  if (
    net === 'NS_BINDING_ABORTED' ||
    /download is starting|page (was )?closed|target closed|has been closed/i.test(message)
  ) {
    return { code: 'aborted', message, net_error: net };
  }
  return { code: 'navigation_failed', message, net_error: net };
}

/**
 * The header lines of a response as Firefox holds them (F190). Its driver
 * splits every value at its commas and trims each piece, so a date
 * (`Tue, 03 Nov 2026 ...`) and a list come as several headers of one name;
 * Firefox itself holds one value per name, with repeated lines joined by
 * `, `, and the lines of the names whose values hold commas of their own
 * (`Set-Cookie`, `WWW-Authenticate`, `Proxy-Authenticate`) joined by a line
 * feed; the driver splits `Set-Cookie`'s there and keeps them as lines.
 * Consecutive pieces of one name are made one value again, joined as
 * Firefox joins them: as sent wherever a comma was followed by one space,
 * as in a date and most lists; `a,b` comes back as `a, b`, which the driver
 * no longer tells apart. A value Firefox joined with a line feed is the
 * field lines it joined, one each: no field value holds a line feed
 * (RFC 9110 §5.5), and Chrome and the http path give them so (QA round
 * three, browser-01).
 */
export function joinedHeaders(
  split: readonly { name: string; value: string }[],
): { name: string; value: string }[] {
  const lines: { name: string; value: string }[] = [];
  for (const { name, value } of split) {
    const previous = lines[lines.length - 1];
    const same = previous?.name.toLowerCase() === name.toLowerCase();
    if (previous !== undefined && same && name.toLowerCase() !== 'set-cookie') {
      previous.value = `${previous.value}, ${value}`;
    } else {
      lines.push({ name, value });
    }
  }
  return lines.flatMap(({ name, value }) =>
    value.split('\n').map((line) => ({ name, value: line.trim() })),
  );
}

/**
 * How long the processes of the pages before may take to end before they are
 * ended, and as long again (F262). One whose tab closed ends within some
 * 0.1 s by itself; a service worker would hold it for 30 s.
 */
const PROCESS_GRACE_MS = 1_000;

/** How many tabs are opened to find one in a process of its own. */
const FRESH_TABS = 3;

/** How often the tabs are looked at while some are to close. */
const CLOSE_LOOK_MS = 10;

/** How long the browser may take to open a tab: some 0.1 s, a few seconds on a busy machine. */
const OPEN_LIMIT_MS = 20_000;

/** What the engine hands over when a context is open. */
export interface FirefoxContextParts {
  readonly context: BrowserContext;
  readonly page: Page;
  /** The directory the browser prints into, and its temporary one: its own, removed with it ({@link makePrintDir}). */
  readonly printDir: string;
  /** The paper it prints on. */
  readonly paper: PaperFormat;
  /** The browser's processes that hold pages. */
  readonly processes: Pick<PageProcesses, 'now' | 'since' | 'outlive'>;
  /** Every tab of the browser besides that one, those the driver has not reported included; `null` where it cannot tell. */
  readonly otherTabs: (page: Page) => readonly OtherTab[] | null;
  /** Calls the listener whenever Firefox opens a tab, before the driver reports it; whether it can. */
  readonly onTabOpened: (listener: () => void) => boolean;
  /**
   * The heads of the pages the persona's browser keeps (F178): read from
   * the profile when the context opened, written back when it closes.
   */
  readonly keptHeads: KeptHeads;
  /** The file in the persona's profile that holds them. */
  readonly keptHeadsPath: string;
  /**
   * The entries of the browser's own HTTP cache in the persona's profile
   * (`cache2/entries`), where the bodies of the pages it keeps are: read,
   * never written (browser-05).
   */
  readonly cacheEntries: string;
  readonly browserVersion: string;
  readonly applied: AppliedIdentity;
  /** The persona's seed: its motor profile derives from it. */
  readonly personaSeed: string;
  /** Name of the context's own X display. */
  readonly display: string;
  /** The window of the open tab, which the context raises and gives the keyboard focus (F271, F281). */
  readonly windows: Pick<
    WindowFocus,
    | 'shown'
    | 'adopt'
    | 'activate'
    | 'watched'
    | 'greyed'
    | 'beside'
    | 'withheld'
    | 'held'
    | 'giveKeys'
    | 'takeKeys'
    | 'comings'
    | 'cameAt'
    | 'awaited'
    | 'keys'
    | 'end'
  >;
  readonly selftestPages: readonly SelftestPage[];
  /** The directory the browser saves files into, its own (F225). */
  readonly downloadDir: string;
  readonly log: EngineLog;
  /** Stops the display and releases what the context held. */
  readonly release: () => Promise<void>;
}

/**
 * One open persona context on Camoufox.
 *
 * What a navigation, a flow or a self-test does is the shared session of
 * engine-core; this class supplies what only Firefox does its own way: its
 * error names, its screenshots, printing to a file, its cookie store and
 * its console.
 */
export class FirefoxContext implements EngineContext, SessionDriver {
  /** Camoufox 156 tells its driver nothing of such a link, and loads the page on without a `load` (F290). */
  readonly appLinksUntold = true;
  readonly browserVersion: string;
  readonly applied: AppliedIdentity;
  readonly console = new ConsoleLog();
  /** Says which keys the open page was given (F282). */
  readonly ear = new KeyCounts(() => {
    const own = this.current.mainFrame();
    return [own, ...this.current.frames().filter((frame) => frame !== own)];
  });
  private readonly pageSession: PageSession;
  /** The open tab; replaced by {@link FirefoxContext.freshPage}. */
  private current: Page;
  private input: Promise<X11Input> | null = null;
  private closed = false;
  /** Whether the browser ended, by itself or as it was closed (F336). */
  browserEnded = false;
  /** The tabs this context closed before their first document began, as the driver keeps them (F280). */
  private readonly closedTabs = new WeakSet<object>();
  /** The tabs and windows the persona went back from (F282). */
  private readonly left = new WeakSet<Page>();
  /** Whether this context itself is opening a tab: its report is no page's (F184). */
  private opening = false;
  /** Whether an operation that loads pages came to this browser. */
  private used = false;
  /** Whether the operation that runs asks for a PDF. */
  private prints = false;
  /** Whether it may click, so that a page it loads may open a tab. */
  private clicks = false;
  /** The name of the tab the last operation ran in; `null` for a tab of its own. */
  private tabName: string | null = null;
  /** Sees the prints of the open tab, and knows its own words in the console. */
  private watch: PrintWatch | null = null;
  /**
   * Prints the open page, one print at a time (F252); `null` where the open
   * tab was not listened to from its first page on, or may not be the only
   * one whose prints still come (F262): whose a file is would not be certain.
   */
  private printer: PdfPrinter | null = null;
  /** How many tabs the browser opened since the prints are listened to, less those known to print nothing more. */
  private openedTabs = 0;
  /** When the browser told of each tab a page opened, those that are gone included (F382). */
  private readonly tabsCame: number[] = [];
  /** How many of the tabs that opened since then are gone and known to print nothing more: one of their prints may still wait for images (F345). */
  private settledTabs = 0;
  /** Why this browser is to be replaced, whatever its printer says. */
  private spent: string | null = null;

  /** The order the browser sends each host's cookies in. */
  private readonly sentOrder = new SentOrder();

  /** The files the browser saves (F225). */
  readonly downloads: Downloads;

  constructor(private readonly parts: FirefoxContextParts) {
    this.downloads = new Downloads(parts.log, {
      directory: parts.downloadDir,
      cancel: (id) => cancelById(parts.context, id),
      brokeOff: () => this.messageIn(),
    });
    // From every tab, the open one and those pages opened. Firefox writes a
    // file in its place from the start.
    parts.context.on('request', (request) => {
      this.sentOrder.note(request.url(), request.headers()['cookie']);
    });
    parts.context.on('download', (download) => {
      this.downloads.began(savedFile(download));
    });
    this.browserVersion = parts.browserVersion;
    this.applied = parts.applied;
    this.current = parts.page;
    this.listen(parts.page);
    this.pageSession = new PageSession({
      driver: this,
      personaSeed: parts.personaSeed,
      selftestPages: parts.selftestPages,
      log: parts.log,
    });
    // A browser that ends of itself takes the context along: the next
    // request gets another, as Chromium's does. This is the reason, though
    // the driver tells of the tabs first and one was given for them.
    const ended = () => {
      this.browserEnded = true;
      if (!this.closed) {
        this.spent = 'the browser ended';
      }
    };
    parts.context.on('close', ended);
    // Before the session's own: what that does as it hears of one finds it counted.
    parts.onTabOpened(() => {
      this.openedTabs += 1;
      if (!this.opening) {
        this.tabsCame.push(performance.now());
      }
    });
    if (parts.page.isClosed()) {
      ended();
    }
  }

  /** The open tab as the session drives it: the driver's page, whose reads grant no activation in Firefox. */
  get page(): DriverPage {
    return this.current;
  }

  /**
   * Listens to a tab's console. Firefox reports console calls and uncaught
   * errors to its driver from the browser side; a page cannot tell that
   * somebody listens. From here on the tab's title and document are read by
   * the engine's own expressions.
   */
  private listen(page: Page): void {
    readInPage(page);
    // Every document's answer, for the page the browser will show when it
    // revalidates it (F178). Read from the driver, never from the page.
    page.on('response', (response) => {
      let document = false;
      try {
        const asked = response.request();
        document = asked.isNavigationRequest() && asked.frame() === page.mainFrame();
      } catch {
        // A request without a frame (a service worker's) is no document of the tab.
      }
      if (document) {
        response.headersArray().then(
          (headers) => {
            this.parts.keptHeads.note(
              response.url(),
              response.status(),
              joinedHeaders(headers),
              Date.now(),
            );
          },
          () => undefined,
        );
      }
    });
    page.on('console', (message) => {
      const text = message.text();
      if (PrintWatch.tells(text)) {
        return;
      }
      this.console.add({
        level: CONSOLE_LEVELS[message.type()] ?? 'info',
        source: 'console-api',
        text,
        url: message.location().url || null,
      });
      letGoOfMessage(page, message);
    });
    page.on('pageerror', (error) => {
      this.console.add({ level: 'error', source: 'javascript', text: error.message, url: null });
      letGoOfError(page, error);
    });
  }

  /**
   * Replaces the open tab by a fresh one of the same window (F96). The new
   * tab is there before the old one goes: a window whose last tab closes
   * closes itself.
   *
   * A page of the request before may have a print under way that begins long
   * after its tab closed, and may be another caller's (F262). For an
   * operation that asks for a PDF the fresh tab is listened to, and prints
   * only once no process is left in which such a print could begin.
   */
  async freshPage(): Promise<void> {
    // A print nobody knows the end of is the browser's, whatever tab is open.
    this.spent ??= this.printer?.worn ?? null;
    this.printer?.close();
    this.printer = null;
    this.watch?.close();
    if (!this.prints) {
      const previous = this.current;
      await this.openTab();
      await previous.close().catch(() => undefined);
    } else if (await this.openOnlyTab()) {
      await this.watchPrints();
    } else {
      this.wearOut(
        'a tab or a process of the pages before a PDF was asked for did not end, and may still print',
      );
    }
    await this.refocus();
  }

  /** Nothing is printed in this browser any more. */
  private wearOut(reason: string): void {
    this.spent ??= reason;
    this.parts.log.warn({ reason: this.spent }, 'nothing is printed in this browser any more');
  }

  private async openTab(): Promise<void> {
    this.opening = true;
    // The browser opens the tab in a window of its own: the one shown since.
    const before = await this.parts.windows.shown();
    let timer: NodeJS.Timeout | undefined;
    const next = await Promise.race([
      this.parts.context.newPage(),
      new Promise<never>((_resolve, reject) => {
        timer = setTimeout(() => {
          this.spent ??= 'it did not open a tab in time';
          reject(new EngineError('internal', 'the browser did not open a tab in time'));
        }, OPEN_LIMIT_MS);
      }),
    ]).finally(() => {
      clearTimeout(timer);
      // One that comes later is a tab nobody asked for.
      this.opening = false;
    });
    this.listen(next);
    this.current = next;
    await this.parts.windows.adopt(before);
  }

  /**
   * Opens a fresh tab and ends every other, its process too. Whether the
   * fresh tab is the only one of the browser, its process the only one left
   * that holds a page, and held none before it.
   *
   * The tabs go first, one that waits for its document too: a site may answer
   * it in this very moment, and it would move into a process that is not there
   * yet. Once its tab is gone, an answer brings no page any more.
   */
  private async openOnlyTab(): Promise<boolean> {
    const { processes, log } = this.parts;
    for (let nth = 0; nth < FRESH_TABS; nth += 1) {
      const before = processes.now();
      await this.openTab();
      const { current } = this;
      const fresh = processes.since(before).length > 0;
      if (
        (await this.closeOthers()) &&
        // Else it shares a process that was there: while it holds that one,
        // the next tab gets another. So does the next where a page before
        // moved into another process meanwhile.
        fresh &&
        (await processes.outlive(before, PROCESS_GRACE_MS, ({ pid, name }) => {
          log.info({ pid, name }, 'a process that outlived its pages was ended');
        })) &&
        // The browser has handled what came of them by the time it answers.
        (await endsWithin(current.evaluate('0'), PROCESS_GRACE_MS)) &&
        this.parts.otherTabs(current)?.length === 0 &&
        processes.now().length === 1
      ) {
        return true;
      }
    }
    return false;
  }

  /** Closes every tab besides the open one. Whether none is left. */
  private async closeOthers(): Promise<boolean> {
    const until = performance.now() + PROCESS_GRACE_MS;
    for (;;) {
      const others = this.parts.otherTabs(this.current);
      if (others === null || others.length === 0 || performance.now() >= until) {
        return others?.length === 0;
      }
      for (const tab of others) {
        if (!tab.began) {
          this.closedTabs.add(tab.kept);
        }
        tab.close().catch(() => undefined);
      }
      await sleep(CLOSE_LOOK_MS);
    }
  }

  /**
   * Whether a tab is open whose prints may be another request's: any that
   * the open tab did not lead to, and any at all where nothing was clicked,
   * since no page opens one by itself then.
   */
  private foreignTab(): boolean {
    const others = this.parts.otherTabs(this.current);
    return others === null || others.some((tab) => !this.clicks || !tab.own);
  }

  /**
   * How many tabs that opened since the prints are listened to are gone, and
   * are not known to print nothing more (F346). None where nobody can tell
   * the tabs: nothing is printed then anyway.
   */
  private goneTabs(): number {
    const others = this.parts.otherTabs(this.current);
    return others === null ? 0 : this.openedTabs - others.length;
  }

  /** The refusal of a PDF where such a tab may still print, which makes the browser one to replace. */
  private mayStillPrint(): PrintUnavailable {
    const why = 'a tab a page opened is gone, and its page may still print';
    this.wearOut(why);
    return new PrintUnavailable(why);
  }

  /**
   * Whether no print can begin any more of a tab that opened since the
   * prints are listened to and is gone, whoever closed it (F346). A print
   * begins in the process of its page: so the open tab's is the only process
   * left, and the open page answers, which it does not while a script of
   * another page holds that process.
   */
  private async goneTabsPrintNoMore(): Promise<boolean> {
    const gone = this.goneTabs();
    if (gone <= 0) {
      return true;
    }
    const alone = async () => {
      const until = performance.now() + PROCESS_GRACE_MS;
      while (this.parts.processes.now().length !== 1) {
        if (performance.now() >= until) {
          return false;
        }
        await sleep(CLOSE_LOOK_MS);
      }
      return true;
    };
    const ended = await Promise.all([
      alone(),
      endsWithin(this.current.evaluate('0'), PROCESS_GRACE_MS),
    ]);
    if (ended.includes(false)) {
      return false;
    }
    this.openedTabs -= gone;
    this.settledTabs += gone;
    return true;
  }

  /** Listens to the prints of the open tab, which has loaded nothing yet, and prints its pages. */
  private async watchPrints(): Promise<void> {
    let watch: PrintWatch;
    try {
      watch = await PrintWatch.of(
        this.parts.context,
        this.parts.printDir,
        () => this.current,
        () => this.foreignTab(),
        () => {
          const others = this.parts.otherTabs(this.current);
          return others === null || others.length >= this.parts.context.pages().length;
        },
        () => this.settledTabs + this.goneTabs() > 0,
      );
    } catch (error) {
      const why = error instanceof Error ? error.message.split('\n')[0] : String(error);
      this.watch = null;
      this.wearOut(
        `the browser did not take the listener (${why ?? ''}): a page may still print unheard`,
      );
      return;
    }
    this.watch = watch;
    this.openedTabs = 0;
    this.settledTabs = 0;
    // Through the gate, as every key of the persona's: a `pdf` step whose
    // time ran out presses nothing once its grant is revoked (review of #96).
    this.printer = new PdfPrinter(watch, async (sent) => {
      if (!(await this.holdsKeys())) {
        throw new PrintUnavailable('a window in front of the page has the keys that print it');
      }
      if (this.goneTabs() > 0) {
        // It went while the page was waited for to have the keys (F346).
        throw this.mayStillPrint();
      }
      await pressPrint(new GatedInput(await this.device()), sleep, sent);
    });
  }

  /**
   * Runs an operation that loads pages in the tab of that name, or in one of
   * its own; `prints` says whether it asks for a PDF, `clicks` whether it
   * may click on a page.
   */
  private async loads<T>(
    { prints, clicks, tab }: { prints: boolean; clicks: boolean; tab: string | null },
    work: () => Promise<T>,
  ): Promise<T> {
    this.prints = prints;
    this.clicks = clicks;
    const kept = this.used && tab !== null && tab === this.tabName;
    this.tabName = tab;
    if (prints && !this.used) {
      await this.watchPrints();
    }
    this.used = true;
    // The session may still replace a tab of that name (one that answers
    // nothing, or whose load it could not stop): its printer goes with it.
    if (kept && this.printer !== null) {
      await this.watch?.vouch();
    }
    return work();
  }

  /**
   * Raises the open tab's window and gives it the display's keyboard focus
   * again, as a window manager does when a window opens or one in front of
   * it closes: with none, the focus would follow the pointer, and Firefox
   * would not be told its window has it (the review of #115). It is the
   * open tab's window, not the largest: one that is just going, or another
   * a page opened, never takes it (F271). At its best: it never fails what
   * it follows.
   */
  private async refocus(): Promise<void> {
    if (!this.closed) {
      await this.parts.windows.activate(500);
    }
  }

  /**
   * The context's tabs besides the open one: tabs a page opened (F184). One
   * the driver reports only as it closes is none any more, though the driver
   * still lists it then: the persona goes back from nothing (F338).
   */
  otherTabs(): readonly DriverTab[] {
    return this.parts.context.pages().filter((page) => page !== this.current && !page.isClosed());
  }

  /**
   * Closes every tab of the browser besides the open one, those the driver
   * has not reported included (F280), within 1 s. A tab that stays, or tabs
   * nobody can tell, make the browser one to replace: nothing is printed in
   * it any more.
   */
  async closeOtherTabs(): Promise<void> {
    if (this.opening) {
      // The fresh tab is among them. Who opens it closes the others.
      return;
    }
    if (this.parts.otherTabs(this.current)?.length === 0) {
      return;
    }
    if (!(await this.closeOthers())) {
      this.wearOut(
        'a tab a page opened did not close, or nobody can tell the tabs of the browser, and one may still print',
      );
    }
    // As after a fresh tab: the driver may never have reported them.
    await this.refocus();
  }

  /**
   * Selects the open tab in its window and raises the window, as a click on
   * the tab does (F184). With no window manager, Firefox does not raise it
   * itself: a window a page opened at its own size stayed above the page,
   * and the persona's click and keys went into it (F281). The context
   * raises it and gives it the focus, as a window manager does once a
   * person clicks the browser's window.
   */
  async front(): Promise<void> {
    const tab = this.current;
    await this.settled();
    if (this.closed || this.current !== tab) {
      // Another request's by now: the go this was of is over.
      return;
    }
    await tab.bringToFront();
    await this.refocus();
  }

  /**
   * Whether a message of the browser's own, such as the one Firefox shows
   * where a file it saves broke off (F389), has the keys in place of the
   * page: the window has the focus, the page has none, and the window is
   * greyed out as a whole. The page is asked in the driver's own world,
   * which it cannot see. `false` where it does not answer.
   */
  async covered(): Promise<boolean> {
    const { windows } = this.parts;
    const tab = this.current;
    if (this.closed || !windows.watched || windows.awaited) {
      return false;
    }
    if ((await windows.withheld()) || !(await windows.keys())) {
      return false;
    }
    const asked = tab.evaluate<boolean>('document.hasFocus()').catch(() => true);
    return (
      (await endsWithin(asked, SETTLE_LIMIT_MS)) &&
      !(await asked) &&
      (await windows.greyed()) &&
      tab === this.current
    );
  }

  /**
   * The open tab where the message of a file that broke off is in its window
   * (F389). `null` while a tab or a window a page opened is there too, one
   * the driver has not reported included: the message may be of a file of its.
   */
  private async messageIn(): Promise<Page | null> {
    const tab = this.current;
    const alone = () =>
      !this.parts.windows.beside && this.parts.otherTabs(tab)?.length === 0 && tab === this.current;
    return alone() && (await this.covered()) && alone() ? tab : null;
  }

  withheld(): Promise<boolean> {
    return this.parts.windows.withheld();
  }

  readonly dialog = {
    open: () => this.parts.windows.held,
    giveKeys: () => this.parts.windows.giveKeys(),
    takeKeys: () => this.parts.windows.takeKeys(),
  };

  /**
   * How many windows and tabs came so far. The display tells of a window as
   * it is made, the browser of a tab, which is no window of the display's: one
   * that closes itself at once may be gone before the hand looks, and took the
   * key of that moment (F382).
   */
  comings(): number {
    return this.parts.windows.comings + this.tabsCame.length;
  }

  cameAt(nth: number): number | undefined {
    const { windows } = this.parts;
    const made = Array.from({ length: windows.comings }, (_, at) => windows.cameAt(at) ?? 0);
    return [...made, ...this.tabsCame].sort((one, other) => one - other)[nth];
  }

  coming(): boolean {
    return this.parts.windows.awaited;
  }

  keys(): Promise<boolean> {
    return this.parts.windows.keys();
  }

  /**
   * Sees that the open page has the focus, right before keys that are the
   * browser's go out, and puts it in front again where it has not: a window
   * that just opened, and that the driver may not have reported, takes the
   * focus some 80 ms after it is shown. Where one is there the page must
   * keep the focus for longer than that. Behind a modal dialog it has none.
   *
   * @returns whether the keys reach the page; `true` for one that cannot say.
   */
  private async holdsKeys(): Promise<boolean> {
    const { windows } = this.parts;
    const until = performance.now() + 2 * PROCESS_GRACE_MS;
    for (let seen = 0; ;) {
      const asked = this.current.evaluate<boolean>('document.hasFocus()');
      if (!(await endsWithin(asked, SETTLE_LIMIT_MS))) {
        return true;
      }
      if ((await asked) && (await windows.keys())) {
        seen += 1;
        if (!windows.beside || seen >= KEYS_LOOKS) {
          return true;
        }
      } else {
        seen = 0;
        if (performance.now() >= until || (await windows.withheld())) {
          return false;
        }
        await endsWithin(this.front(), PROCESS_GRACE_MS);
      }
      await new Promise((resolve) => setTimeout(resolve, KEYS_REST_MS));
    }
  }

  /**
   * Waits until the page of a window that just opened has the focus, for
   * {@link SETTLE_LIMIT_MS} at most. Camoufox gives it to that page once the
   * window is painted, some 80 ms after it is shown, and takes it from
   * whatever has it then: a persona back at its page before that lost the
   * focus and had it again, and the page heard of the window twice (F282).
   * The question is asked in the driver's own world, which the page cannot
   * see. A window the driver has not reported cannot be asked; the persona
   * looks at such a one for longer than this takes (F280). Nor is one the
   * persona went back from before: it has no focus to take.
   */
  private async settled(): Promise<void> {
    const { windows } = this.parts;
    let until = performance.now() + SETTLE_LIMIT_MS;
    const over = () => !windows.beside || performance.now() >= until;
    const settles = async (page: Page): Promise<void> => {
      while (!page.isClosed() && !over()) {
        // One that cannot be asked, between two documents, is asked again.
        const has = page.evaluate<boolean>('document.hasFocus()').then((focused) => {
          if (!focused) {
            throw new Error('the page of the window has not the focus yet');
          }
        });
        if (await endsWithin(has, Math.min(SETTLE_MORE_MS, until - performance.now()))) {
          this.left.add(page);
          // Of windows that open together each has it in turn, the last for good.
          until = Math.min(until, performance.now() + SETTLE_MORE_MS);
          return;
        }
        await new Promise((resolve) => setTimeout(resolve, SETTLE_REST_MS));
      }
    };
    while (!over()) {
      const pages = this.parts.context
        .pages()
        .filter((page) => page !== this.current && !page.isClosed() && !this.left.has(page));
      if (pages.length === 0) {
        return;
      }
      await Promise.all(pages.map(settles));
      if (windows.beside) {
        // Out of time: not waited for again.
        for (const page of pages) {
          this.left.add(page);
        }
      }
    }
  }

  onOpenedTab(listener: (pending: boolean) => void): void {
    this.parts.context.on('page', (page) => {
      if (page.isClosed() && this.closedTabs.has(keptTab(page) ?? this)) {
        // One this context closed before its first document began, which
        // the driver reports as it closes (F280): it had no page that could
        // print. One that began is judged as any other.
        return;
      }
      if (!this.opening && page !== this.current) {
        if (!this.clicks || this.foreignTab()) {
          this.watch?.estrange();
        }
        // A tab or a window a page opened: once it closes (the session
        // closes it outside a flow), the browser's window gets the focus back.
        page.once('close', () => void this.refocus());
        listener(false);
      }
    });
    const heard = this.parts.onTabOpened(() => {
      if (!this.opening) {
        listener(true);
      }
    });
    if (!heard) {
      this.parts.log.warn(
        {},
        'the driver does not tell of a tab before its site answered: a flow does not go back from one',
      );
    }
  }

  classifyError(thrown: unknown): NavigationError {
    return classifyNavigationError(thrown);
  }

  /**
   * After a failed navigation Firefox loads its own error page, and a
   * navigation started meanwhile is interrupted by it. A short rest lets
   * that finish.
   */
  async settleAfterFailure(error: NavigationError): Promise<void> {
    if (error.code !== 'aborted' && error.code !== 'timeout') {
      await sleep(400);
    }
  }

  /**
   * `window.stop()`, which is what Firefox's Stop button comes to and its
   * driver has no command for, asked in the driver's own world, where the
   * page before has replaced nothing. Firefox asks for no page again by
   * itself once it shows its own: there is nothing to stop then (F261).
   */
  async stopLoading(failed: boolean): Promise<void> {
    if (!failed) {
      await this.current.evaluate('window.stop()');
    }
  }

  async screenshot(
    options: ScreenshotOptions,
  ): Promise<{ data: Buffer; sideEffects: SideEffect[]; format: 'png' | 'jpeg'; cut?: string }> {
    // The driver draws the page from the browser side: the page neither
    // resizes nor scrolls, for the viewport and for the whole document
    // alike. Firefox encodes PNG and JPEG; a WebP request gets a PNG.
    const format = options.format === 'jpeg' ? 'jpeg' : 'png';
    // The tab open as the picture is asked for, however long it takes.
    const page = this.current;
    const shoot = (clip?: PictureSize) =>
      page.screenshot({
        type: format,
        fullPage: options.full_page,
        ...(format === 'jpeg' ? { quality: options.quality ?? 80 } : {}),
        // The page is drawn as it is, a blinking text cursor included (F354).
        caret: 'initial',
        ...(clip === undefined ? {} : { clip: { x: 0, y: 0, ...clip } }),
      });
    try {
      return { data: await shoot(), sideEffects: [], format };
    } catch (thrown) {
      if (!isTooLarge(thrown)) {
        throw thrown;
      }
    }
    // Refused before anything was drawn: the page is larger than a picture
    // may be, and its first part is taken (F333).
    try {
      const size = await page.evaluate<PictureSize>(READ_DOCUMENT_SIZE);
      const kept = pictureOf(size);
      const data = await shoot(kept);
      if (kept.width === size.width && kept.height === size.height) {
        // The page became smaller since: this is the whole of it.
        return { data, sideEffects: [], format };
      }
      return {
        data,
        sideEffects: [],
        format,
        cut: `the page is ${size.width} by ${size.height} pixels, more than Firefox draws in one picture: it holds its first ${kept.width} by ${kept.height}`,
      };
    } catch (thrown) {
      if (page.isClosed()) {
        throw thrown;
      }
      throw new ScreenshotUnavailable(
        'the page is larger than Firefox draws, and its first part could not be drawn either',
        { cause: thrown },
      );
    }
  }

  private device(): Promise<X11Input> {
    // Firefox composes a dead key and the letter after it (`´`, `e` as
    // `é`) once its focus is its own (`focusmanager.testmode` off; the
    // review of #115; QA round three, browser-07, typed such letters on
    // lent keys here). The device outlives the request that opens it (the
    // review of #116).
    this.input ??= outsideRequest(() =>
      X11Input.open(this.parts.display, { deadKeys: true, log: this.parts.log }),
    );
    return this.input;
  }

  /**
   * Why the browser is to be replaced: a print nobody knows the end of (the
   * reviews of #116), a PDF that could not be told from another page's, or
   * more printed than a browser's directory is to hold (F262), or a file it
   * did not give up (F225).
   */
  get worn(): string | null {
    const known = this.spent ?? this.printer?.worn ?? this.downloads.worn;
    if (known !== null) {
      return known;
    }
    const bytes = printDirBytes(this.parts.printDir);
    return bytes > PRINT_DIR_LIMIT_BYTES
      ? `its pages printed ${String(Math.round(bytes / 1024 / 1024))} MB that nobody asked for`
      : null;
  }

  /**
   * Prints the page to a file with the keyboard shortcut a person uses.
   * The profile is set to print without a dialog into one file; the page
   * sees `beforeprint` and `afterprint`, as for any print. A tab whose
   * prints were not listened to from its first page on prints nothing
   * (F262), and the browser is replaced for the next request.
   *
   * No option is followed: a page is the paper the persona's Firefox
   * prints on, upright and with backgrounds, whatever is asked (F340).
   * Where something else was asked for, that is said.
   *
   * @param imagesMs how long the print may wait for images of its own (F345); the print's own time by default.
   */
  async pdf(
    options: PdfOptions,
    imagesMs?: number,
  ): Promise<{ data: Buffer; sideEffects: SideEffect[]; ignored?: string }> {
    const ignored = ignoredPdfOptions(options, this.parts.paper);
    if (this.printer === null || this.spent !== null) {
      // A tab that did not close, for one, may print (F280).
      this.spent ??=
        'a PDF is asked for in a tab kept from before, and whose prints this browser runs is not certain';
      throw new PrintUnavailable(this.spent);
    }
    const asked = performance.now();
    const [quiet] = await Promise.all([
      this.goneTabsPrintNoMore(),
      // One the page opened may be in front without the session knowing of it
      // (its site has not answered yet), and would be given the keys. Its
      // window has them where it opened at a size of its own (F282), and a
      // dialog of the browser's may have them with no tab (a colour to
      // choose). Twice the time: the waits of a tab alone may take 1 s.
      this.parts.otherTabs(this.current)?.length === 0
        ? this.refocus()
        : endsWithin(this.front(), 2 * PROCESS_GRACE_MS),
    ]);
    if (!quiet) {
      throw this.mayStillPrint();
    }
    const data = await this.printer.print(
      imagesMs === undefined ? undefined : imagesMs - (performance.now() - asked),
    );
    return {
      data,
      sideEffects: ['beforeprint', 'afterprint'],
      ...(ignored === null ? {} : { ignored }),
    };
  }

  /**
   * A document's status and header lines as the tab shows them: the lines
   * as Firefox received them, not split at commas (F190); for a `304` the
   * page the browser kept, brought up to date by the 304's fields, where
   * its head is kept, and the wire's `304` where it is not (F178).
   */
  async shownHead(response: DriverResponse): Promise<ShownHead | null> {
    const status = response.status();
    const headers = joinedHeaders(await response.headersArray());
    const kept =
      status === 304 ? this.parts.keptHeads.shown(response.url(), headers, Date.now()) : null;
    return kept ?? { status, headers };
  }

  /**
   * The body of the page Firefox kept, where it revalidated it and shows it
   * (QA round three, browser-05): the driver refuses a body for the wire's
   * `304`, so the engine reads the page's entry of the browser's own cache
   * in the persona's profile, as Firefox serves it to the tab, never
   * through the page. Only where the engine keeps the page's head, whose
   * `Content-Encoding` it undoes, at most `limit` bytes; `null` where the entry is not the whole
   * page.
   */
  async keptBody(response: DriverResponse, limit: number): Promise<Buffer | null> {
    if (response.status() !== 304) {
      return null;
    }
    const kept = this.parts.keptHeads.shown(response.url(), [], Date.now());
    if (kept === null) {
      return null;
    }
    return readKeptBody(this.parts.cacheEntries, response.url(), kept.headers, limit);
  }

  async protocolOf(response: DriverResponse): Promise<string | null> {
    // The responses the session hands back are the driver's own.
    const version = await (response as Partial<Response>).httpVersion?.().catch(() => null);
    return version == null ? null : (PROTOCOLS[version] ?? version.toLowerCase());
  }

  async cookies(): Promise<BrowserCookie[]> {
    const listed = await this.parts.context.cookies();
    return listed.map((cookie) => ({ ...cookie, name: cookieNameFromDriver(cookie.name) }));
  }

  async setCookie(cookie: Cookie, ended: Cookie | null): Promise<boolean> {
    const given = (one: Cookie) => {
      // The driver takes a cookie by its domain: without a leading dot it is
      // kept host-only, as a response without a Domain attribute sets it.
      const param = toBrowserCookieParam(one);
      delete param.url;
      return {
        ...param,
        name: cookieNameForDriver(one.name),
        domain: one.host_only ? one.domain : `.${one.domain}`,
      };
    };
    // The browser takes the cookies of one call in one go, on the thread that
    // gives its requests their cookies: none goes out between the two.
    await this.parts.context.addCookies((ended === null ? [cookie] : [ended, cookie]).map(given));
    return true;
  }

  windowOrigin(): Point {
    // The window sits at the display's origin, and a page reads the same
    // (`shownWindow`, F298).
    return { x: 0, y: 0 };
  }

  openInput(): Promise<InputDevice> {
    return this.device();
  }

  navigate(request: NavigateRequest, env: OperationEnv): Promise<PageResult> {
    return this.loads(
      {
        prints: request.capture.pdf !== null,
        // On its way in, and to answer a consent dialog: otherwise a visit
        // moves, scrolls and rests on the page itself.
        clicks:
          request.behavior?.entry !== undefined || request.behavior?.consent !== undefined,
        tab: request.tab ?? null,
      },
      () => this.pageSession.navigate(request, env),
    );
  }

  flow(request: FlowRequest, env: OperationEnv, emit: (event: FlowEvent) => void): Promise<void> {
    const prints =
      request.capture.pdf !== null ||
      request.actions.some(
        (step) => step.action === 'pdf' || (step.action === 'extract' && step.capture.pdf !== null),
      );
    return this.loads({ prints, clicks: true, tab: null }, () =>
      this.pageSession.flow(request, env, emit),
    );
  }

  async exportState(request: ExportStateRequest): Promise<ExportStateResponse> {
    const state = await this.pageSession.exportState(request);
    return { ...state, cookies: this.sentOrder.sorted(request.origin, state.cookies) };
  }

  importState(request: ImportStateRequest): Promise<ImportStateResponse> {
    return this.pageSession.importState(request);
  }

  selftest(request: SelftestRequest, env: OperationEnv): Promise<SelftestResponse> {
    return this.loads({ prints: false, clicks: false, tab: null }, () =>
      this.pageSession.selftest(request, env),
    );
  }

  /** Writes the kept heads into the profile, whole or not at all (F178). */
  private async keepHeads(): Promise<void> {
    const { keptHeadsPath } = this.parts;
    const next = `${keptHeadsPath}.next`;
    try {
      await writeFile(next, this.parts.keptHeads.serialize(Date.now()), { mode: 0o600 });
      await rename(next, keptHeadsPath);
    } catch (error) {
      this.parts.log.warn({ err: error }, 'the heads of the kept pages could not be written');
    }
  }

  async close(): Promise<void> {
    if (this.closed) {
      return;
    }
    this.closed = true;
    this.browserEnded = true;
    this.printer?.close();
    this.watch?.end();
    // The windows go now: none of them is to have the focus.
    this.parts.windows.end();
    try {
      await this.pageSession.close();
      await (await this.input?.catch(() => null))?.close();
      // Closing the context ends the browser the way a person quits it:
      // cookies and storage are flushed to the profile.
      await this.parts.context.close();
    } catch (error) {
      this.parts.log.warn({ err: error }, 'closing the browser failed');
    } finally {
      // The driver removes its own directory with the browser; what was
      // still being written is gone with it.
      await this.downloads.close();
      await this.keepHeads();
      // A page printed and not handed over is kept by nobody (the third
      // review of #116).
      await dropPrintDir(this.parts.printDir).catch((error: unknown) => {
        this.parts.log.warn({ err: error }, 'a print directory could not be removed');
      });
      await this.parts.release();
    }
  }
}
