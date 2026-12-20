import { readFile, rename, rm, stat, writeFile } from 'node:fs/promises';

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
  ScreenshotOptions,
  SelftestPage,
  SelftestRequest,
  SelftestResponse,
  SideEffect,
} from '@kage/contract';
import {
  ConsoleLog,
  EngineError,
  GatedInput,
  PageSession,
  giveTopWindowFocus,
  PrintUnavailable,
  X11Input,
  childGrant,
  currentGrant,
  outsideRequest,
  toBrowserCookieParam,
  withInputGrant,
  type BrowserCookie,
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
} from '@kage/engine-core';
import type { BrowserContext, Page, Response } from 'playwright-core';

import { keptBody as readKeptBody } from './cache-entry.js';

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
 * The keyboard shortcut a person prints a page with, `Control` and `p`, on
 * `device`: the gated device, so that it acts only for a step or request
 * whose input grant is still active (QA round four input-01, the review of
 * #96). `Control` is let up whatever happened to the `p`.
 *
 * @param sent called right before the `p` goes out, and only where the gate lets it: from then on the browser may print.
 */
export async function pressPrint(
  device: InputDevice,
  wait: (ms: number) => Promise<void> = sleep,
  sent: () => void = () => undefined,
): Promise<void> {
  await device.keyDown('Control');
  try {
    await wait(60);
    if (currentGrant()?.active === true) {
      sent();
    }
    await device.keyDown('p');
    await wait(70);
    await device.keyUp('p');
    await wait(40);
  } finally {
    await device.keyUp('Control');
  }
  await device.flush();
}

/** How often a print looks whether its file is complete. */
const PRINT_LOOK_MS = 200;

/**
 * How long a print may take, its wait for the print before it included
 * (the review of #116): less than the session's limit for a PDF (two read
 * limits, 20 s, counted from when the print is asked), so that a print the
 * browser never wrote fails as such, never as a page whose renderer is
 * stuck.
 */
const PRINT_BUDGET_MS = 18_000;

/** What printing reads of the file system, the clock, and how it waits between looks. */
export interface PrintFiles {
  /** The size of the file; `-1` when there is none. */
  size(path: string): Promise<number>;
  /** The file's bytes. */
  read(path: string): Promise<Buffer>;
  /** Removes the file; one that is not there is no error. */
  remove(path: string): Promise<void>;
  /** The time now, in milliseconds. */
  now(): number;
  /** Waits `ms` milliseconds. */
  wait(ms: number): Promise<void>;
}

const printFiles: PrintFiles = {
  size: (path) =>
    stat(path).then(
      (found) => found.size,
      () => -1,
    ),
  read: (path) => readFile(path),
  remove: (path) => rm(path, { force: true }),
  // A clock no change of the machine's time moves (the review of #116).
  now: () => performance.now(),
  wait: sleep,
};

/**
 * How long Firefox may take to write a print's file once its keys went out
 * (the review of #116). A heavy page's file may come long after the print
 * asking for it gave up. After this long without one nobody knows whether
 * it still comes: this browser prints nothing more.
 */
const PRINT_LOST_MS = 120_000;

/** The least time a print that waited for another must have left for its own page; with less it presses nothing. */
const PRINT_LEAST_MS = 2_000;

/** What a print asks the browser with: the keys, and where it says that `Control` and `p` are about to reach it. */
export type PrintPress = (sent: () => void) => Promise<void>;

/** The keys of one print, as they go. */
interface Press {
  /** Whether the key that prints went out: from then on the file may come. */
  sent: boolean;
  /** When the press was over, by its end or its failure; `null` while it is not. */
  over: number | null;
  /** Why it failed, if it did. */
  refused: { readonly why: unknown } | null;
}

/**
 * Prints pages into the one file the profile prints to (F252). Firefox
 * takes the file's name from a preference it reads when it starts, so
 * every print of a context is written to the same file: the prints are
 * kept apart by their order, one at a time, not by their files.
 *
 * A print belongs to the step or request that asked for it (its input
 * grant): once that ended, the print hands nothing over, and once the
 * print ended, it presses nothing more. From the moment its keys reached
 * the browser it holds the file, until the file came and was removed, and
 * never by the time alone (the review of #116): a print that ended without
 * its file goes on holding it, and a print asked for meanwhile waits for it
 * within its own time. A file that has not come within
 * {@link PRINT_LOST_MS} of the keys is lost: the browser prints nothing
 * more. From the moment a print ended without its file until that file
 * came, the browser must not be given another operation that loads pages
 * ({@link PdfPrinter.worn}): a page may keep the keys from the browser, and
 * no file comes then at all (the third review of #116).
 *
 * Nothing ties a file to the keys that asked for it: a page that prints
 * itself (`window.print()`) has the browser write the same file, and the
 * first file that stops growing is taken for the one asked for.
 */
export class PdfPrinter {
  /** Whether a print holds the file. */
  private busy = false;
  /** Whether the browser was asked for a file that never came. */
  private gone = false;
  /**
   * Whether the keys of a print went out and its file was neither taken nor
   * removed since: it may still come. Set as the keys go out, so that a
   * print cut off is seen at once and not at its next look.
   */
  private awaited = false;
  /** Whether the context closed: the file is the next browser's now. */
  private closed = false;

  /**
   * @param path the file the browser prints into.
   * @param press asks the browser to print, as a person does; it calls `sent` right before the key that prints.
   * @param files the file system, the clock and the waits; the real ones by default.
   * @param budgetMs how long a print may take, its wait for the one before included.
   * @param lostMs how long after its keys a print's file may still come.
   */
  constructor(
    private readonly path: string,
    private readonly press: PrintPress,
    private readonly files: PrintFiles = printFiles,
    private readonly budgetMs: number = PRINT_BUDGET_MS,
    private readonly lostMs: number = PRINT_LOST_MS,
  ) {}

  /**
   * Why the browser must be replaced before its next operation that loads
   * pages: the keys of a print went out, and its file was not taken or
   * removed since (the third and fourth reviews of #116). So a print under
   * way says it too; one that was handed its file does not. `null` while
   * the browser need not be replaced, and again once the file came.
   */
  get worn(): string | null {
    return (
      this.lost ??
      (this.awaited
        ? 'a print ended without its file, which Firefox may still write where the next one would be read'
        : null)
    );
  }

  /** Why nothing more is printed until the browser was replaced; `null` while prints go on. */
  get lost(): string | null {
    return this.gone
      ? `Firefox wrote no file for a print within ${String(this.lostMs)} ms of its keys, and may still write it where the next one would be read`
      : null;
  }

  /** Ends the prints under way: the context closes, and the profile's file is the next browser's. */
  close(): void {
    this.closed = true;
  }

  /**
   * Prints the page and reads the file.
   *
   * @throws PrintUnavailable when the print before it left it no time, the browser wrote no file in time, or a print's file was lost.
   * @throws EngineError `internal` when the step or request that asked ended first (or there is none), or the context closed.
   */
  async print(): Promise<Buffer> {
    const deadline = this.files.now() + this.budgetMs;
    const grant = currentGrant();
    /** Fails a print that nobody waits for any more. */
    const asked = () => {
      if (this.closed || grant?.active !== true) {
        throw new EngineError('internal', 'the step or request that asked for the PDF has ended');
      }
    };
    asked();
    while (this.busy) {
      if (this.files.now() >= deadline - PRINT_LEAST_MS) {
        throw new PrintUnavailable(
          'the print before it is still running: the profile prints every page into one file',
        );
      }
      await this.files.wait(PRINT_LOOK_MS);
      asked();
    }
    if (this.lost !== null) {
      throw new PrintUnavailable(this.lost);
    }
    this.busy = true;
    // The keys have a grant of their own inside the print's, taken back
    // when the print ends: keys that wait for the display are not pressed
    // later, in the page the tab shows by then.
    const keys = childGrant();
    const press: Press = { sent: false, over: null, refused: null };
    /** Whether the file came and was removed: nothing more is to come. */
    let taken = false;
    try {
      await this.files.remove(this.path);
      asked();
      withInputGrant(keys, () =>
        this.press(() => {
          press.sent = true;
          this.awaited = true;
        }),
      ).then(
        () => {
          press.over = this.files.now();
        },
        (why: unknown) => {
          press.over = this.files.now();
          press.refused = { why };
        },
      );
      let size = -1;
      while (this.files.now() < deadline) {
        await this.files.wait(PRINT_LOOK_MS);
        if (press.refused !== null) {
          throw press.refused.why;
        }
        asked();
        if (press.over === null) {
          continue;
        }
        const current = await this.files.size(this.path);
        // The file is complete when it stopped growing.
        if (current > 0 && current === size) {
          asked();
          const data = await this.files.read(this.path);
          await this.files.remove(this.path);
          this.awaited = false;
          taken = true;
          asked();
          return data;
        }
        size = current;
      }
      throw new PrintUnavailable(
        `Firefox wrote no PDF within ${String(this.budgetMs)} ms`,
        press.sent,
      );
    } finally {
      // Marked at once; what it lets up is let up on the side.
      void keys.revoke();
      if (press.sent && !taken) {
        void this.hold(press);
      } else {
        this.busy = false;
      }
    }
  }

  /**
   * Holds the file for a print that ended without it, until the file came
   * and was removed. One that does not come in time is lost, and the file
   * is never free again.
   */
  private async hold(press: Press): Promise<void> {
    const ended = this.files.now();
    let size = -1;
    while (this.files.now() < (press.over ?? ended) + this.lostMs) {
      await this.files.wait(PRINT_LOOK_MS);
      const current = await this.files.size(this.path).catch(() => -1);
      if (this.closed) {
        return;
      }
      if (current > 0 && current === size) {
        try {
          await this.files.remove(this.path);
          this.awaited = false;
          this.busy = false;
          return;
        } catch {
          // It is still there: looked at again.
        }
      }
      size = current;
    }
    this.gone = true;
    this.busy = false;
  }
}

/** What the engine hands over when a context is open. */
export interface FirefoxContextParts {
  readonly context: BrowserContext;
  readonly page: Page;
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
  /** Where the browser writes a printed page. */
  readonly pdfPath: string;
  readonly selftestPages: readonly SelftestPage[];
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
  readonly browserVersion: string;
  readonly applied: AppliedIdentity;
  readonly console = new ConsoleLog();
  private readonly pageSession: PageSession;
  /** The open tab; replaced by {@link FirefoxContext.freshPage}. */
  private current: Page;
  private input: Promise<X11Input> | null = null;
  private closed = false;
  /** Whether {@link FirefoxContext.freshPage} is opening a tab: its report is no page's (F184). */
  private opening = false;
  /** Prints the open page, one print at a time (F252). */
  private readonly printer: PdfPrinter;

  constructor(private readonly parts: FirefoxContextParts) {
    this.browserVersion = parts.browserVersion;
    this.applied = parts.applied;
    this.current = parts.page;
    this.listen(parts.page);
    // Through the gate, as every key of the persona's: a `pdf` step whose
    // time ran out presses nothing once its grant is revoked (review of #96).
    this.printer = new PdfPrinter(parts.pdfPath, async (sent) => {
      await pressPrint(new GatedInput(await this.device()), sleep, sent);
    });
    this.pageSession = new PageSession({
      driver: this,
      personaSeed: parts.personaSeed,
      selftestPages: parts.selftestPages,
      log: parts.log,
    });
  }

  /** The open tab as the session drives it: the driver's page, whose reads grant no activation in Firefox. */
  get page(): DriverPage {
    return this.current;
  }

  /**
   * Listens to a tab's console. Firefox reports console calls and uncaught
   * errors to its driver from the browser side; a page cannot tell that
   * somebody listens.
   */
  private listen(page: Page): void {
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
      this.console.add({
        level: CONSOLE_LEVELS[message.type()] ?? 'info',
        source: 'console-api',
        text: message.text(),
        url: message.location().url || null,
      });
    });
    page.on('pageerror', (error) => {
      this.console.add({ level: 'error', source: 'javascript', text: error.message, url: null });
    });
  }

  /**
   * Replaces the open tab by a fresh one of the same window (F96). The new
   * tab is there before the old one goes: a window whose last tab closes
   * closes itself.
   */
  async freshPage(): Promise<void> {
    this.opening = true;
    const next = await this.parts.context.newPage().finally(() => {
      this.opening = false;
    });
    this.listen(next);
    const previous = this.current;
    this.current = next;
    await previous.close().catch(() => undefined);
    await this.refocus();
  }

  /**
   * Gives the browser's window the display's keyboard focus again, as a
   * window manager does when a window opens or the focused one closes:
   * with none, the focus would follow the pointer, and Firefox would not
   * be told its window has it (the review of #115). At its best: it never
   * fails what it follows.
   */
  private async refocus(): Promise<void> {
    if (!this.closed) {
      await giveTopWindowFocus(this.parts.display, this.parts.log, 500);
    }
  }

  /** The context's tabs besides the open one: tabs a page opened (F184). */
  otherTabs(): readonly DriverTab[] {
    return this.parts.context.pages().filter((page) => page !== this.current);
  }

  async closeTab(tab: Page): Promise<void> {
    await tab.close().catch(() => undefined);
  }

  /** Selects the open tab in its window and raises the window, as a click on the tab does (F184). */
  async front(): Promise<void> {
    await this.current.bringToFront();
  }

  onOpenedTab(listener: () => void): void {
    this.parts.context.on('page', (page) => {
      if (!this.opening && page !== this.current) {
        // A tab or a window a page opened: once it closes (the session
        // closes it outside a flow), the browser's window gets the focus back.
        page.once('close', () => void this.refocus());
        listener();
      }
    });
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
  ): Promise<{ data: Buffer; sideEffects: SideEffect[]; format: 'png' | 'jpeg' }> {
    // The driver draws the page from the browser side: the page neither
    // resizes nor scrolls, for the viewport and for the whole document
    // alike. Firefox encodes PNG and JPEG; a WebP request gets a PNG.
    const format = options.format === 'jpeg' ? 'jpeg' : 'png';
    const data = await this.current.screenshot({
      type: format,
      fullPage: options.full_page,
      ...(format === 'jpeg' ? { quality: options.quality ?? 80 } : {}),
    });
    return { data, sideEffects: [], format };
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

  /** A print whose file may still come where the next one would be read (the review of #116). */
  get worn(): string | null {
    return this.printer.worn;
  }

  /**
   * Prints the page to a file with the keyboard shortcut a person uses.
   * The profile is set to print without a dialog into one file; the page
   * sees `beforeprint` and `afterprint`, as for any print.
   *
   * Paper size and orientation are the profile's (A4, portrait, with
   * backgrounds): Firefox takes them from preferences, not per print.
   */
  async pdf(): Promise<{ data: Buffer; sideEffects: SideEffect[] }> {
    const data = await this.printer.print();
    return { data, sideEffects: ['beforeprint', 'afterprint'] };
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
    return this.parts.context.cookies();
  }

  async setCookie(cookie: Cookie): Promise<boolean> {
    // The driver takes a cookie by its domain: without a leading dot it is
    // kept host-only, as a response without a Domain attribute sets it.
    const param = toBrowserCookieParam(cookie);
    delete param.url;
    await this.parts.context.addCookies([
      { ...param, domain: cookie.host_only ? cookie.domain : `.${cookie.domain}` },
    ]);
    return true;
  }

  windowOrigin(): Point {
    // The window sits at the display's origin; the position a page reads
    // is the fingerprint's.
    return { x: 0, y: 0 };
  }

  openInput(): Promise<InputDevice> {
    return this.device();
  }

  navigate(request: NavigateRequest, env: OperationEnv): Promise<PageResult> {
    return this.pageSession.navigate(request, env);
  }

  flow(request: FlowRequest, env: OperationEnv, emit: (event: FlowEvent) => void): Promise<void> {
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
    this.printer.close();
    try {
      await this.pageSession.close();
      await (await this.input?.catch(() => null))?.close();
      // Closing the context ends the browser the way a person quits it:
      // cookies and storage are flushed to the profile.
      await this.parts.context.close();
    } catch (error) {
      this.parts.log.warn({ err: error }, 'closing the browser failed');
    } finally {
      await this.keepHeads();
      // A page printed and not handed over is kept by nobody: the context is
      // closed, and no print of it reads the file any more (the third review
      // of #116). A browser whose close failed may live on and write it once
      // more: the next one's print removes what lies there first.
      await rm(this.parts.pdfPath, { force: true }).catch((error: unknown) => {
        this.parts.log.warn({ err: error }, 'a left print could not be removed');
      });
      await this.parts.release();
    }
  }
}
