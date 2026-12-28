import { AsyncLocalStorage, AsyncResource } from 'node:async_hooks';
import { randomBytes } from 'node:crypto';

import {
  CONSENT_ANSWER_ALLOWANCE_MS,
  DEFAULT_CHALLENGE_WAIT_MS,
  DEFAULT_MAX_BODY_BYTES,
  DEFAULT_NAVIGATE_TIMEOUT_MS,
  MAX_NOTE_LENGTH,
  MAX_PAGE_DOCUMENTS,
  MAX_PAGE_LINKS,
  MAX_URL_LENGTH,
  stillConflicts,
  type ArtifactRef,
  type BehaviorOptions,
  type BehaviorReport,
  type CaptureNote,
  type CapturedBody,
  type CaptureOptions,
  type ConsentReport,
  type Cookie,
  type Entry,
  type EntryReport,
  type ExportStateRequest,
  type ExportStateResponse,
  type FlowAction,
  type FlowEvent,
  type FlowRequest,
  type ImportStateRequest,
  type ImportStateResponse,
  type NavigateRequest,
  type MissingPart,
  type NavigationError,
  type PageLink,
  type PageResult,
  type PdfOptions,
  type RedirectHop,
  type RejectedCookie,
  type ScreenshotFormat,
  type ScreenshotOptions,
  type ScrollEnd,
  type SelftestPage,
  type SelftestRequest,
  type SelftestResponse,
  type SideEffect,
  type StorageEntry,
  type WaitUntil,
  type XhrCapture,
  type XhrKind,
} from '@kage/contract';

import {
  BehaviorError,
  GatedInput,
  Human,
  InputCovered,
  WAITS,
  childGrant,
  closeByHand,
  currentGrant,
  leftByTab,
  lookExpression,
  motorProfile,
  pressExpression,
  READ_SCROLL_BOX,
  READ_WORDS,
  wheelReachesExpression,
  withoutInputGrant,
  withInputGrant,
  tempo,
  EMPTY_TAB_LABEL,
  TAB_LOOK_AFTER_MS,
  drawEmptyTabLook,
  type BehaviorCounts,
  type Box,
  type ElementLook,
  type InTheWay,
  type InputDevice,
  type KeyEar,
  type MotorProfile,
  type PageSurface,
  type Point,
  type PressAsk,
  type RevealStep,
  type ScrollBox,
  type SurfaceMetrics,
  type Tempo,
} from './behavior/index.js';
import { forBrowser, isUnknownToDriver } from './browser-selectors.js';
import {
  DEFAULT_MAX_XHR_RESPONSES,
  MAX_XHR_BODIES,
  XhrCollector,
  bodyStart,
  cutBodies,
  mediaType,
  captureBody,
  httpOrigin,
  matchesContentType,
  toHeaders,
  truncateText,
} from './capture.js';
import {
  challengeSignals,
  findInterstitial,
  signalAddress,
  waitForChallenge,
  type ChallengeWait,
  type PageObservation,
} from './challenge.js';
import {
  cookieKey,
  exportedCookies,
  importRejection,
  isExpired,
  toContractCookie,
  unseenKeys,
  type BrowserCookie,
} from './cookies.js';
import { ArtifactPathError } from './artifacts.js';
import type { ConsoleLog, LogSpan } from './console-log.js';
import type { Downloads, FileRead } from './downloads.js';
import { downloadId } from './driver-download.js';
import {
  EngineError,
  PrintUnavailable,
  ScreenshotUnavailable,
  type EngineLog,
  type OperationEnv,
} from './engine.js';
import {
  CAPTURE_RESERVE_MS,
  DEFAULT_FLOW_TIMEOUT_MS,
  FlowStepError,
  runFlow,
  type FlowHost,
  type PageMark,
  type ShortcutKey,
} from './flow/executor.js';
import {
  INPUT_LOST,
  givesInput,
  inputLost,
  inputSeenExpression,
  type InputSeen,
} from './flow/input-reached.js';
import {
  NOTE_FOCUS,
  READ_ALL_SELECTED,
  READ_PICKER,
  dateTakenExpression,
  keysPlaceExpression,
  type KeysPlace,
} from './flow/field.js';
import {
  CHOICE_LIMIT_MS,
  CHOICE_LOOK_MS,
  choiceExpression,
  selectExpression,
  type SelectState,
} from './flow/select.js';
import { urlMatcher } from './flow/url-glob.js';
import {
  ADDRESS_LIMIT,
  CUT,
  STORAGE_AREA_LIMIT,
  addressKey,
  isOverlong,
  keptText,
} from './page-text.js';
import { letGoOfBody } from './driver-body.js';
import { RunningRequests } from './running-requests.js';
import { SeededRandom } from './seeded-random.js';
import { SEEN } from './seen.js';
import {
  ConsentHand,
  consentAtExpression,
  consentBoxExpression,
  consentChoicesOffExpression,
  consentFindOf,
  consentLookExpression,
  consentShownExpression,
  type ConsentAsk,
  type ConsentElsewhere,
  type ConsentFind,
  type ConsentLook,
  type ConsentPage,
} from './consent.js';
import type { TableRow } from './selftest/pages.js';
import { NavigationFailed, runSelftest, type LoadedPage } from './selftest/run.js';

/**
 * The part of a browser driver's page that the shared session uses. Both
 * engines drive their browser through a Playwright-compatible library, so
 * one description fits both; each engine hands its own page over.
 */
export interface DriverRequest {
  url(): string;
  method(): string;
  resourceType(): string;
  isNavigationRequest(): boolean;
  frame(): unknown;
  headers(): Record<string, string>;
  redirectedFrom(): DriverRequest | null;
  response(): Promise<DriverResponse | null>;
  /** Why the request failed, in the browser's own name for it; `null` while it has not. */
  failure(): { readonly errorText: string } | null;
}

/** A response as the driver reports it. */
export interface DriverResponse {
  url(): string;
  status(): number;
  headers(): Record<string, string>;
  headersArray(): Promise<{ name: string; value: string }[]>;
  body(): Promise<Buffer>;
  request(): DriverRequest;
}

/** A frame of a page. */
export interface DriverFrame {
  url(): string;
}

type LoadState = 'commit' | 'domcontentloaded' | 'load';

/**
 * A page as the driver exposes it.
 *
 * The four members that read the page (`title`, `content`,
 * `waitForSelector`, `evaluate`) must leave it as it was: an isolated
 * world, and nothing a browser takes for its user (spec §10.2). A driver
 * that marks an evaluation as a user gesture does not qualify, so an
 * engine with such a driver hands over a page that reads another way
 * (engine-chromium's `pageWithReader`); the parity suite checks both.
 */
export interface DriverPage {
  url(): string;
  /** The title of the document, up to `MAX_TITLE_LENGTH` characters. */
  title(): Promise<string>;
  /**
   * The document as markup, doctype included: whole where it takes at most
   * `maxBytes` bytes as UTF-8, else a first part that takes a little more.
   * `signal` says that nobody waits for it any more.
   */
  content(maxBytes: number, signal?: AbortSignal): Promise<string>;
  mainFrame(): DriverFrame;
  frames(): DriverFrame[];
  goto(
    url: string,
    options: { waitUntil: LoadState; timeout: number },
  ): Promise<DriverResponse | null>;
  /**
   * Goes back one history entry. The session asks for the commit only: a
   * page that comes back out of the browser's back/forward cache fires no
   * `load`, and a wait for one never ends (follow-up F21).
   */
  goBack(options: { waitUntil: LoadState; timeout: number }): Promise<DriverResponse | null>;
  /**
   * The address of the history entry before the open one: `null` when the
   * tab holds none, `undefined` when the browser cannot say without moving.
   * Asked before any way back (F96): a tab whose only entry before is the
   * blank page it began with goes nowhere. An engine whose browser cannot
   * be asked leaves it out.
   */
  entryBefore?(): Promise<string | null | undefined>;
  waitForSelector(
    selector: string,
    options: { state: 'attached'; timeout: number },
  ): Promise<unknown>;
  waitForLoadState(state: 'domcontentloaded' | 'load', options: { timeout: number }): Promise<void>;
  /** Runs an expression where the page cannot observe it: an isolated world, no user gesture. */
  evaluate<T>(expression: string): Promise<T>;
  click(selector: string, options: { timeout: number }): Promise<void>;
  hover(selector: string, options: { timeout: number }): Promise<void>;
  fill(selector: string, value: string, options: { timeout: number }): Promise<void>;
  selectOption(selector: string, value: string, options: { timeout: number }): Promise<unknown>;
  readonly keyboard: { press(key: string): Promise<void> };
  readonly mouse: {
    move(x: number, y: number): Promise<void>;
    wheel(deltaX: number, deltaY: number): Promise<void>;
  };
  /**
   * A request that was sent (`request`), that ended without an answer
   * (`requestfailed`: the network failed it, or the browser broke it off),
   * or whose answer was read to its end (`requestfinished`).
   */
  on(
    event: 'request' | 'requestfailed' | 'requestfinished',
    listener: (request: DriverRequest) => void,
  ): unknown;
  on(event: 'response', listener: (response: DriverResponse) => void): unknown;
  on(event: 'domcontentloaded' | 'load' | 'crash' | 'close', listener: () => void): unknown;
  on(event: 'download', listener: (download: DriverDownload) => void): unknown;
  /**
   * A frame shows another address: a document the browser put there, one it
   * brought back out of its back/forward cache, or an address a script gave
   * the page. Nothing of what is there now was asked or logged before it.
   */
  on(event: 'framenavigated', listener: (frame: DriverFrame) => void): unknown;
  /**
   * Calls `listener` whenever the tab shows a page it had left, as it was, out
   * of the browser's back/forward cache, and never for an address a script
   * gave the page or for one of its fragments. An engine whose browser loads
   * such a page anew (Firefox as Kage runs it) leaves it out.
   */
  onRestored?(listener: () => void): void;
}

/**
 * A file the browser began to save in place of showing a page. The session
 * only counts it: the browser saves it as it would for a person, and it
 * goes with the context.
 */
export interface DriverDownload {
  url(): string;
}

/**
 * A tab of the context besides the persona's open one: one a page opened
 * (a link with `target=_blank`, `window.open` after a click). It is never
 * driven; the session only reads its address and closes it (F184).
 */
export interface DriverTab {
  url(): string;
}

/** The body of an answer as far as it was read. */
export interface ReadBody {
  readonly body: Uint8Array;
  /** How many bytes the whole has: at least as many as `body`, exact where that is known. */
  readonly size: number;
}

/** What only an engine knows how to do with its browser. */
export interface SessionDriver {
  readonly page: DriverPage;
  /**
   * Whether the browser of the context ended, by itself or as it was
   * closed; its tabs are gone with it (F336).
   */
  readonly browserEnded: boolean;
  /**
   * Whether a read of the tab waits, while the tab waits for a new document
   * of its main frame, until that document comes (Chrome: its reads go to
   * the document the tab will show). An engine whose reads are answered by
   * the document before (Firefox) leaves it out (QA round four, flow-01):
   * there the session holds what reads the page for a result (a capture, a
   * step that looks at the page or waits for it) as Chrome's reads wait,
   * and nothing that acts on the page (F235).
   */
  readonly readsWaitForCommit?: boolean;
  /**
   * Whether the browser neither tells of an app's link a page opens
   * (`tel:`, `zoommtg:`) nor stops loading the page for it (Firefox): the
   * page then never gets further than `interactive` (F290). An engine
   * without it (Chrome) announces the link as a document that failed, and
   * its page is `complete` at once.
   */
  readonly appLinksUntold?: boolean;
  /**
   * Whether the browser tells no end of an answer that no cache may keep and
   * the page's script does not read (Chrome), so that a wait for an idle
   * network must not wait for it (F543).
   */
  readonly unreadUntold?: boolean;
  /**
   * Whether the browser keeps the page before on the screen until a new
   * document paints, and drops the input that comes meanwhile (Chrome's
   * `PaintHolding`, F421). An engine whose browser drops none leaves it out.
   */
  readonly holdsFirstPaint?: boolean;
  /**
   * Whether the browser puts questions and windows of its own over a page
   * that neither the driver nor the display tells of, and that take the
   * pointer: Chrome's question whether a site may send messages (F636), its
   * window for a passkey (F637).
   */
  readonly overPageUntold?: boolean;
  /** The key a person holds for the browser's own shortcuts on the system the persona claims; `Control` where it is left out (F529). */
  readonly shortcutKey?: ShortcutKey;
  /**
   * Whether the browser's window for a colour or a date lies over the page
   * and takes its keys and presses until it is shut (Chrome's, F544).
   * Firefox's is a window of the system's, which is seen to as one.
   */
  readonly pickerTakesKeys?: boolean;
  /**
   * Whether `Shift+Tab` gives a page the keys again that a `Tab` took out of
   * it. Where it does not, the persona does not go back: the flow has failed
   * by then, and its tab ends with it. An engine without it says yes.
   */
  readonly tabReturns?: boolean;
  /**
   * The context's tabs besides the open one, in the order the browser
   * reported them: tabs a page opened (F184). A tab the browser has not
   * reported yet (a driver may wait for its first document) is not among
   * them.
   */
  otherTabs(): readonly DriverTab[];
  /** Closes one of them, and returns once it is gone or was given up. It never throws. */
  closeTab?(tab: DriverTab): Promise<void>;
  /**
   * Closes every tab of the browser besides the open one, those it has not
   * reported included (F280), and returns once they are gone or were given
   * up. It never throws. An engine without it closes those it reported, by
   * {@link SessionDriver.closeTab}.
   */
  closeOtherTabs?(): Promise<void>;
  /**
   * Puts the open tab in front of its window again, as a person does who
   * goes back to it; the others stay open behind it (F184).
   */
  front(): Promise<void>;
  /**
   * Whether another tab may be in front of the open one with nobody told of
   * it (F531): Chrome shows a tab again that a page uses again by its name,
   * says nothing of it, and lets every page say that it has the focus. True
   * while there is such a tab, one the browser has not reported included. An
   * engine whose page knows whether it has the focus has no need of it.
   */
  mayBeBehind?(): boolean;
  /**
   * Whether a modal dialog of the browser's own (a file to choose) is all
   * that keeps the open tab from the keys while it is open (F282): the page
   * has no focus then, as in a person's browser, however often it is put in
   * front, and no other window has it either. An engine without it has none
   * that its page hears of.
   */
  withheld?(): Promise<boolean>;
  /**
   * What the browser shows of its own over the open tab, which the persona
   * closes by hand: Firefox's window to choose a file in (F292), Chrome's
   * print preview (F579).
   */
  readonly dialog?: {
    /** What a step calls it that fails by it. */
    readonly name: string;
    /** Whether one is open that keeps the open tab from input. */
    open(): boolean;
    /**
     * Calls `listener` as one opens behind which the page stands still: it
     * runs no script or draws nothing, so that no read of it may be
     * answered. The persona closes such a one at once. An engine whose page
     * goes on leaves it out, and its dialog waits for the next act.
     */
    onStill?(listener: () => void): void;
    /** Goes to the window it is open over, where that is not the open tab's: before the look at it. */
    goTo?(): Promise<void>;
    /** Comes back from there, whether it is closed or not. */
    comeBack?(): Promise<void>;
    /** Gives it the keys, for the one that closes it: whether it has them. */
    giveKeys(): Promise<boolean>;
    /** Takes them from it where it is still open. */
    takeKeys(): Promise<void>;
  };
  /**
   * How many windows the browser began to open so far (F282): it grows at
   * once, before the browser gives a key to the new one, and long before it
   * reports a tab. An engine without it does not know.
   */
  comings?(): number;
  /** When the window after the first `nth` of those began to come (`performance.now()`). */
  cameAt?(nth: number): number | undefined;
  /** Whether one of them is yet to be shown, or to be given the focus; for a bounded time where it never is. */
  coming?(): boolean;
  /** Hears which keys the open page was given (F282). An engine without it cannot say. */
  readonly ear?: KeyEar;
  /**
   * Whether something in the open tab's own window has the keys in place of
   * its page: the message Firefox shows where a file it saves broke off
   * (F389). An engine without it shows none.
   */
  covered?(): Promise<boolean>;
  /**
   * Whether the display's keys go to the open tab's window, and to no
   * window that is on its way (F282). An engine without it does not know.
   */
  keys?(): Promise<boolean>;
  /**
   * Whether a tab behind the open one took the focus from its page, which is
   * shown still (F668). An engine without it has no page that could.
   */
  robbed?(): Promise<boolean>;
  /** Takes the focus from the open tab's window for so many ms and gives it back: whether it has it again. */
  leave?(ms: number): Promise<boolean>;
  /**
   * Calls `listener` whenever the browser reports a tab a page opened
   * (F184); never for the tab {@link SessionDriver.freshPage} opens. An
   * engine that knows of a tab before it can report it calls it then too,
   * with `pending` (F280). A tab it reports may be closed already.
   */
  onOpenedTab(listener: (pending?: boolean, tab?: DriverTab) => void): void;
  /** Turns what the driver threw for a navigation into the contract's error. */
  classifyError(thrown: unknown): NavigationError;
  /** Waits until the browser has settled after a failed navigation. */
  settleAfterFailure(error: NavigationError): Promise<void>;
  /**
   * Stops what the open tab still loads, as a person's Stop button does,
   * once the request it was for is over (F261). It stops the tab open as it
   * is called, and no later one.
   *
   * @param failed whether the load failed, rather than being under way
   * still: the browser shows its own page in its place or is about to, and
   * where that page would ask again the stop waits for it.
   */
  stopLoading(failed: boolean): Promise<void>;
  /**
   * Takes a screenshot. `format` is the format of the data, which is the
   * one asked for wherever the browser can encode it; `cut` says why the
   * picture holds only the first part of the page, where it does.
   *
   * @throws ScreenshotUnavailable when the browser cannot draw the page; the browser is as it was.
   */
  screenshot(options: ScreenshotOptions): Promise<{
    data: Buffer;
    sideEffects: SideEffect[];
    format: ScreenshotFormat;
    cut?: string;
  }>;
  /**
   * Prints the page. `ignored` names the options the browser could not follow, where there are any.
   *
   * @param imagesMs how long the print may wait for images it loads itself, where the browser waits for them (F345); the driver's own bound by default.
   */
  pdf(
    options: PdfOptions,
    imagesMs?: number,
  ): Promise<{ data: Buffer; sideEffects: SideEffect[]; ignored?: string }>;
  /** The protocol a response arrived over, in the short form (`h2`, `http/1.1`); `null` when unknown. */
  protocolOf(response: DriverResponse): Promise<string | null>;
  /** The log of the context: an operation reports the entries added while it ran. */
  readonly console: ConsoleLog;
  /** The browser's cookies: every one that may go to `origin`, others too. */
  cookies(origin: string): Promise<BrowserCookie[]>;
  /**
   * Stores a cookie; false when the browser refused it. With `ended`, its
   * deletion, right after that, so that the browser takes it for a new one.
   */
  setCookie(cookie: Cookie, ended: Cookie | null): Promise<boolean>;
  /** Where the browser window's top left corner really is on the display. */
  windowOrigin(outer: { readonly width: number; readonly height: number }): Point;
  /** Opens the mouse and keyboard of the context's display. */
  openInput(): Promise<InputDevice>;
  /**
   * Replaces the open tab by a fresh one (F96): a new tab of the same
   * window, with no history and nothing of what the tab showed, the old
   * one closed once the new one is there. `page` is the new tab afterwards;
   * the session listens to it anew.
   */
  freshPage(): Promise<void>;
  /**
   * The redirects the main frame's latest document request was answered
   * with when it ended without a document, in order; empty when it got
   * one. Chrome hands the driver no redirect it refuses to follow (to
   * `file:`, `data:`, `ftp:`, `javascript:`): only its debugger saw the
   * answer and its `Location` (F167). An engine whose driver reports every
   * redirect leaves it out.
   */
  unansweredRedirects?(): RedirectHop[];
  /**
   * The status and header lines of a document's response as the tab shows
   * it, where the driver's own say otherwise: Firefox's driver splits every
   * header value at its commas (F190), and a page the browser revalidated
   * is the stored response it shows, not the wire's `304` (F178). `null`
   * where the driver's are right; an engine whose driver always is leaves
   * it out.
   */
  shownHead?(response: DriverResponse): Promise<ShownHead | null>;
  /**
   * The status of the error answer the main frame's latest document
   * request got at `url`, where the browser replaced it with its own page
   * and its driver names no response for it (Chrome, F204); `null` when no
   * such answer is known. An engine whose driver keeps the response leaves
   * it out.
   */
  replacedStatus?(url: string): number | null;
  /**
   * The status and head of an answer the main frame's latest document
   * request got at `url` that showed no page and that its driver names no
   * response for, where the browser broke the load off (Chrome at a `304`
   * it kept no page for, QA round three class-02); `null` when no such
   * answer is known. An engine whose driver keeps the response leaves it
   * out.
   */
  unshownAnswer?(url: string): ShownHead | null;
  /**
   * The body of an answer once it ended, or its beginning of at least
   * `limit` bytes; `null` where it cannot be had with bounded memory.
   * An engine whose driver bounds what it unpacks may leave it out: the
   * driver's own body is read there. Chrome's gives a document as text it
   * has already read, so its engine asks for the bytes sent (F565).
   *
   * @param signal says that nobody waits for it any more.
   */
  boundedBody?(
    response: DriverResponse,
    limit: number,
    signal?: AbortSignal,
  ): Promise<ReadBody | null>;
  /** Says whether the request captures bodies of answers to scripts, before its page asks for any. */
  wantBodies?(wanted: boolean): void;
  /**
   * The body of the page the browser kept and shows where it revalidated
   * it and its driver gives no body (Firefox's gives only the wire's `304`
   * and refuses a body for any `3xx`, QA round three browser-05); `null`
   * where it cannot be had; at most `limit` bytes of it. An engine whose driver gives the kept body
   * leaves it out.
   */
  keptBody?(response: DriverResponse, limit: number): Promise<Buffer | null>;
  /**
   * Whether the browser broke off the latest load of the tab's document.
   * An engine that has {@link SessionDriver.unshownAnswer} has it: the head
   * of a `304` is known before the page Chrome kept is shown for it.
   */
  brokeOff?(): boolean;
  /**
   * The last redirect of a load of the tab's document that failed or was
   * given up; `null` for none, and once the tab was sent to where it led by
   * itself. Chrome's driver may report the request for it only after it said
   * that the load failed, as a navigation of its own: with no redirect
   * before it, and with no word of its end (F351).
   */
  gaveUpAt?(): GivenUp | null;
  /**
   * The files the browser saves (F225). An engine without it hands none
   * over, and a result answered with a file does not name it.
   */
  readonly downloads?: Downloads;
}

/** The bytes of a saved file as a result has them, cut at its limit; `null` where there are none. */
function bodyOfFile({ read, most }: SavedAnswer): CapturedBody | null {
  return read.data === null ? null : { ...captureBody(read.data, most), bytes: read.bytes };
}

/** The file a request was answered with, as read from the browser's own download (F225). */
interface SavedAnswer {
  readonly address: string;
  readonly read: FileRead;
  /** The most the request takes of it. */
  readonly most: number;
}

/** The head of a response as the tab shows it (see {@link SessionDriver.shownHead}). */
export interface ShownHead {
  readonly status: number;
  /** The header lines in order, names as the browser gives them. */
  readonly headers: readonly { readonly name: string; readonly value: string }[];
}

/** What a session is made of. */
export interface SessionParts {
  readonly driver: SessionDriver;
  /** The persona's seed: its motor profile and every behavior stream derive from it. */
  readonly personaSeed: string;
  readonly selftestPages: readonly SelftestPage[];
  readonly log: EngineLog;
  /**
   * Longest a read of a page may take before the page counts as one that
   * does not answer (F103); {@link READ_LIMIT_MS} unless a test says.
   */
  readonly readLimitMs?: number;
  /** How long past its own time a flow's captures may go on; {@link FLOW_CAPTURES_MS} unless a test says. */
  readonly flowCapturesMs?: number;
}

/**
 * Longest one read of a page may take (its title, text, document, a
 * measurement of the behavior engine) before the page counts as one that
 * does not answer: a renderer that crashed, or one whose script never
 * yields. A healthy page answers in milliseconds, its whole document of a
 * few megabytes in under a second (F103).
 */
export const READ_LIMIT_MS = 10_000;

/**
 * How many reads' time a screenshot or a PDF of a page may take: the
 * renderer paints the whole page for them, which takes longer than a read
 * on a long page, and a slow one that succeeds is kept (F103). Twice the
 * read limit stays within the slack the server's bound leaves past a
 * navigation's own times.
 */
const ARTIFACT_READS = 2;

/**
 * How long past a navigation's own time its print may wait for its images
 * (F356). Less than the slack of the server's bound (`navigateBoundMs`),
 * with room for the file to be read and the answer to be sent.
 */
export const NAVIGATION_IMAGES_MS = 20_000;

/**
 * How long past a flow's own time its captures may go on (F625). The server
 * ends the context `FLOW_SLACK_MS` (10 s) past that time, and every step's
 * result with it: this leaves room for the tabs to close and the answer to
 * travel.
 */
export const FLOW_CAPTURES_MS = 7000;

/** Why the open page answers no read any more (F103). */
interface Unanswering {
  /** How the request reports it. */
  readonly code: 'timeout' | 'navigation_failed' | 'aborted';
  readonly message: string;
  /** The browser's own name for it, where it has one. */
  readonly net_error?: string | null;
}

/**
 * A navigation of the main frame under way (QA round four, flow-01): the
 * latest request for its document, and the first of its redirect chain,
 * asked at `since` from the page at `from`. The hops of one chain are one
 * wait.
 */
interface Sending {
  readonly request: DriverRequest;
  readonly chain: DriverRequest;
  readonly since: number;
  /**
   * The response of the document the chain was asked from (the page the
   * tab showed then; `null` for a typed address's), whatever address its
   * script had given it.
   */
  readonly from: DriverResponse | null;
  /**
   * Whether `request` was answered by a redirect: the driver reports it
   * finished (`requestfinished`) before the next hop is asked, and the
   * chain goes on with that hop (the second review of #112).
   */
  readonly redirected: boolean;
}

/**
 * What ends the reads of a flow whose time for its captures is over (F625):
 * the tab is given up, as one whose page answers no read is, and what was
 * read of the page until then is kept.
 */
const CAPTURES_OVER: Unanswering = {
  code: 'timeout',
  message: "the flow's time was over before its page was read",
};

/** The last redirect of a load that ended with no document (F351). */
export interface GivenUp {
  /** The address it was answered at. */
  readonly from: string;
  /** Where it led. */
  readonly to: string;
  /** How many redirects the load had been answered with, this one included. */
  readonly hops: number;
}

/** A request for a document of the tab that failed. */
interface FailedLoad {
  readonly request: DriverRequest;
  /** Whether the tab still waited for it. */
  readonly awaited: boolean;
  /** How many documents the tab had asked for. */
  readonly asked: number;
}

/** How many failed loads are kept: a redirect of one may be told that much later. */
const FAILED_LOADS_KEPT = 4;

/** The navigation a way back leaves, while it goes back (F351). */
interface Leaving {
  /** The request it began with. */
  readonly chain: DriverRequest;
  /** Where it led to so far. */
  to: string;
  /** Whether a page of it may still come before the tab goes back: the one that answered, or the browser's own. */
  answered: boolean;
  /** The address of the page the tab showed of it after all, before it went back: its own, or Chrome's error page. */
  shown: string | null;
  /** Whether the browser could not load it, before the tab showed anything of it: its own page comes in place of that. */
  failed: boolean;
  /** What its hops say of the page, in order: for the page only where the tab does not go back. */
  readonly told: (() => void)[];
}

/** A read that was cut because the page does not answer (F103). */
export class PageUnanswering extends Error {
  override readonly name = 'PageUnanswering';
}

/**
 * Work that is over asked for the tab (F252): a step's whose flow gave it
 * up, while that flow's final page is captured or after the flow returned,
 * when the tab is another request's. It reads nothing of the tab and acts
 * on nothing there.
 */
export class TabGivenUp extends Error {
  override readonly name = 'TabGivenUp';
}

/**
 * A request's use of the open tab (F252): the tab it was given, and the
 * document it is on there. Every request has its own, even one that goes
 * on in the tab the request before it left (a crawl's next page).
 */
interface TabUse {
  /** The tab the driver had open when the request was given it. */
  readonly page: DriverPage;
  /** The document the request's work is on. */
  document: DocumentState;
}

/** One request's work, as all that it starts carries it (F252). */
interface RequestWork {
  /** The use of the tab it was given; `null` until then. */
  use: TabUse | null;
  /** Whether its caller went away: nobody waits for what its tab still loads (F261). */
  callerLeft: boolean;
}

/**
 * The use of the tab the work running now belongs to: set for a request
 * when it is given its tab, and carried by everything its work starts,
 * however late that runs (the async context).
 */
const working = new AsyncLocalStorage<RequestWork>();

/**
 * Runs `work` as no request's and under no input grant (F252): for what
 * outlives the request that happens to start it, such as the input device
 * of a context, which would otherwise hold that request's tab, document
 * and grant for as long as it lives (the review of #116).
 */
export function outsideRequest<T>(work: () => T): T {
  return working.exit(() => withoutInputGrant(work));
}

/**
 * A listener of what the browser reports of its tabs. Such a report is no
 * request's or step's work, whatever work's timer or call it came by (a
 * driver may emit an event from inside a step's call): it fills the state
 * of the document the tab is on, never as work that is over (the review
 * of #116).
 */
const heard =
  <A extends unknown[]>(listener: (...args: A) => void) =>
  (...args: A): void => {
    outsideRequest(() => {
      listener(...args);
    });
  };

/**
 * A read the persona's hand made failed because the page moved itself
 * away under it (F192): a meta refresh or a script sent the tab on while
 * the hand read where things were. The hand's work on that page ends
 * there, and where the tab went is the capture's to judge. The message is
 * the driver's, so that anything that names the failure names it as before.
 */
export class PageMoved extends Error {
  override readonly name = 'PageMoved';
}

/**
 * What either driver says of a read whose document went away under it:
 * the page navigated, or the tab it was in is gone. Only on a page that
 * moved is it a {@link PageMoved}.
 */
const DOCUMENT_GONE =
  /Execution context was destroyed|Cannot find context with specified id|Inspected target navigated or closed|No frame for given id found|Target page, context or browser has been closed/;
/**
 * How long a hand's read that failed so waits for the driver to report the
 * page's navigation, which may come just after the failure.
 */
const MOVED_LOOK_MS = 100;
/**
 * How long a page that moved away under the hand is given to load where it
 * went before it is captured, within what the request has left.
 */
const MOVED_SETTLE_MS = 3000;

/** Longest page text read for interstitial detection and evidence. */
const TEXT_LIMIT = 200_000;
/** How long bodies of XHR responses are waited for once the page settled. */
const BODY_WAIT_MS = 5000;
/** How long a click is given to start a navigation. */
const CLICK_NAVIGATION_MS = 15_000;
/**
 * How long an address that changed is given to show its response. A
 * response comes before its document, so an address without one is a
 * document the browser kept or one a script renamed; the moment is for a
 * driver that reports the two the other way round.
 */
const RESPONSE_GRACE_MS = 200;

/**
 * How soon after its tab a browser that ended is told of: the driver tells
 * of both in one moment, the tab first (0 to 1 ms on Chrome 155 and Camoufox
 * 156 as their process was killed). A Firefox whose only tab a page closed
 * quits as well, but later (57 to 574 ms): there the tab closed first. A
 * sidecar held up for as long hears of both at once and takes the tab's
 * close for the browser's end; what the flow did is not done twice then
 * either.
 */
const BROWSER_END_MS = 20;
/** How many opened tabs a step names, as the contract bounds them. */
const OPENED_TABS_LIMIT = 100;

/** How the page of a tab that closed is reported, by itself or with its browser. */
const TAB_CLOSED = 'the tab closed: the page could not be read';
/** Why a flow stopped whose browser ended, for Kage to read. */
const BROWSER_ENDED = 'browser_ended: the browser ended, and the tab closed with it';
/** How a page whose renderer crashed is reported. */
const RENDERER_CRASHED = 'the renderer of the page crashed: the page could not be read';

/** How long the driver may take to name a file it said the browser begins to save (F225). */
const FILE_NAMED_MS = 2000;
/** How long the driver's way back is given to show another page once the driver has answered. */
const BACK_SETTLE_MS = 1000;
/**
 * What the driver's way back says when what it saw end was the load still
 * under way, which the way back broke off (Chrome: `net::ERR_ABORTED`,
 * Firefox: `NS_BINDING_CANCELLED_OLD_LOAD`), not the way back itself.
 */
const BROKEN_OFF = /net::ERR_ABORTED|NS_BINDING_(?:CANCELLED_OLD_LOAD|ABORTED)/;
/**
 * What the drivers call an answer whose connection ended or failed under it,
 * and never one the browser let go itself, for a file or another page (F516),
 * nor an empty error answer, whole as it is, that the browser puts its own page
 * in place of (F621): Firefox has a name for that of a `4xx` and one for that of
 * a `5xx` (F658).
 */
const CUT_SHORT =
  /net::(ERR_(?!ABORTED|HTTP_RESPONSE_CODE_FAILURE)\w+)|(NS_ERROR_NET_(?!(?:EMPTY|ERROR)_RESPONSE)\w+)/;
/**
 * How Firefox names an answer whose head came and that ended too soon. Where
 * not one byte came behind the head, its driver hears of no answer (F646).
 */
const HEAD_CAME = 'NS_ERROR_NET_PARTIAL_TRANSFER';
/**
 * How Firefox names a redirect it does not follow while it keeps the page
 * the redirect was asked from: to an app (`whatsapp:`, `tel:`), to `file:`
 * or `about:`, to a port it blocks. The name alone settles nothing: for an
 * address that was typed, the first brings Firefox's error page all the
 * same (F300, measured on Camoufox 156).
 */
const MAY_KEEP_PAGE = /NS_ERROR_(?:UNKNOWN_PROTOCOL|DOM_BAD_URI|PORT_ACCESS_NOT_ALLOWED)/;
/**
 * How long after a navigation failed the browser's own error page is waited
 * for before the page the tab shows counts as one that stays (F300). It
 * came 14 to 106 ms after the failure on Camoufox 156, about 50 ms on
 * Chrome 155.
 */
const ERROR_PAGE_DUE_MS = 2000;
/**
 * The same where the browser is known to keep the page: 70 ms at most, for a
 * typed address. So it does for a page that ended behind its head, whose
 * answer the driver never names ({@link HEAD_CAME}, F729).
 */
const ERROR_PAGE_UNLIKELY_MS = 300;
/**
 * How long after a page was redirected to what is no web address the driver
 * is given to say that this failed: 1 to 7 ms on Camoufox 156 where it says
 * so at all (F300).
 */
const SILENT_REDIRECT_MS = 300;
/** How often it is looked for one while the driver clicks (F573). */
const SILENT_LOOK_MS = 50;
/** How long the page is asked for its clicks: one that answers does so within a few milliseconds. */
const CLICKS_ASK_MS = 1000;
/** How many clicks the browser gave the document, by its own count. */
const READ_CLICKS = "performance.eventCounts?.get('click') ?? null";
/** How often the driver turns the wheel for one step, at the most: a turn takes the page a window further. */
const DRIVER_TURNS = 200;
/** How often it is looked how far a turn of the driver's wheel took the page. */
const GLIDE_LOOK_MS = 50;
/** At how many looks a page that does not move may still begin to: half a second of one that draws. */
const GLIDE_DUE_LOOKS = 10;
/** How often it is looked at the most, three seconds of such a page: it may go on moving by itself. */
const GLIDE_LOOKS = 60;
/** How long one question whether the page draws takes at the most. */
const GLIDE_DRAWS_MS = 1000;
/** How long a page is given to finish loading after a click or a key led to it. */
const ARRIVAL_LOAD_MS = 4000;
/** How much of a step's time its watch leaves to the step itself: the look at what the tab shows then takes up to half a second. */
const STEP_END_RESERVE_MS = 600;
/**
 * How long a click on a link of the open page is watched once the page has
 * another address and the tab has asked for no document: a site that draws
 * its own pages changes its address and loads nothing, and no document
 * will come however long the wait.
 */
const SOFT_NAVIGATION_MS = 1500;
/** How often a page is asked, 40 ms apart, whether it shows the document a click was answered with. */
const DOCUMENT_LOOKS = 25;
/** How often the hand goes to a link of the open page before it gives up on resting on it. */
const HOVER_ATTEMPTS = 2;
/**
 * How long a flow's page that lost the focus, with no tab reported, waits
 * for the browser to report the tab that took it (F184): a driver reports a
 * tab a page opened once its first document came, which a slow site keeps.
 */
const TAB_REPORT_MS = 1500;
/** How often a page put in front again is asked whether it has the focus, and the rest between two looks (F184). */
const FRONT_LOOKS = 20;
const FRONT_REST_MS = 50;
/** Whether this is over in so many ms, however it ends. */
function overWithin(work: Promise<unknown>, withinMs: number): Promise<boolean> {
  const over = work.then(
    () => true,
    () => true,
  );
  return Number.isFinite(withinMs) ? Promise.race([over, sleep(withinMs).then(() => false)]) : over;
}

/** How many looks in a row find the page without the focus before a key goes to what is in front of it (F390). */
const MESSAGE_LOOKS = 6;
/**
 * How often a page that was put in front and has not the focus yet is put
 * there again, and after how many looks each time (F282): in Firefox the
 * page of a window that just opened may take the focus once more, after the
 * persona went back.
 */
const FRONT_AGAIN = 3;
const FRONT_AGAIN_LOOKS = 4;
/** How often in a row the page is put in front where another window begins to open meanwhile (F282). */
const COMINGS_LOOKS = 5;
/** How long it may take to put the flow's page in front of a tab that was reported, the times more included (F282). */
const FRONT_LIMIT_MS = 5000;
/**
 * How often in a row the persona goes back to a flow's page from a tab it
 * looked at: a page may open the next one the moment it
 * has the focus again (F280).
 */
const EMPTY_TAB_LOOKS = 3;

/** How long the persona looks at a tab that is in front still before it clicks its own tab again, in ms (F533). */
const OWN_TAB_AGAIN_MS = [600, 1500] as const;

/** How long the persona is away from its window that gets its page the focus back, in ms (F668). */
const WINDOW_AWAY_MS = [500, 1400] as const;

/** A tab the page opened is in front of the flow's page after the persona went back to it. */
class TabStays extends FlowStepError {}

/** How long each of the signs of {@link PageSession.tellFront} is waited for. */
const TOLD_FRONT_MS = 250;

/** How often the persona closes the browser's file window in a row before a step says that it stays (F292). */
const DIALOG_CLOSINGS = 3;
/** How many addresses of documents a session remembers its tab to have shown. */
const SHOWN_LIMIT = 256;
/** How often a page that still glides from the last flick is asked where it is, and the rest between two looks. */
const SCROLL_REST_LOOKS = 12;
const SCROLL_REST_MS = 60;
/** Longest text of a link in a page result, and the bounds of its `rel`. */
const LINK_TEXT_LIMIT = 200;
const LINK_REL_TOKENS = 16;
const LINK_REL_TOKEN_LIMIT = 64;
/** Most cells of a table's row a self-test reads, and the longest text and class of one. */
const ROW_CELLS = 32;
const CELL_TEXT_LIMIT = 1000;
const CELL_CLASS_LIMIT = 200;
/** Most characters of all cells and classes a self-test reads of a page. */
const ROWS_TEXT_LIMIT = 1_000_000;
/** Longest report of a page a self-test reads. */
const PUBLISHED_LIMIT = 1_000_000;
/** Most entries of a tab's history that are read by their address: more than a browser keeps. */
const TAB_ENTRIES = 64;
/** Most entries of a storage area that are read. */
const STORAGE_ENTRIES = 200_000;
/** Longest address of one, without its fragment: longer than any address it is compared with. */
const TAB_ADDRESS_LIMIT = 128 * 1024;
/** Most characters of all links of a page result together. */
const LINKS_LIMIT = 8_000_000;

/** What the driver is asked to wait for; the quiet network after the load is Kage's own count (F542). */
const WAIT_UNTIL: Readonly<Record<WaitUntil, LoadState>> = {
  commit: 'commit',
  domcontentloaded: 'domcontentloaded',
  load: 'load',
  network_idle: 'load',
};

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, Math.max(0, ms)));

export const READ_TEXT = `(document.body ? document.body.innerText : '').slice(0, ${TEXT_LIMIT})`;
export const READ_ROWS = `(() => {
  ${CUT}
  let left = ${ROWS_TEXT_LIMIT};
  const take = (text, length) => {
    const taken = cut(text, Math.min(length, left));
    left -= taken.length;
    return taken;
  };
  return Array.from(document.querySelectorAll('tr')).slice(0, 2000).map((row) => {
    const cells = Array.from(row.querySelectorAll('td, th')).slice(0, ${ROW_CELLS});
    return {
      cells: cells.map((cell) => take(cell.innerText, ${CELL_TEXT_LIMIT})),
      classes: cells.map((cell) => take(cell.className, ${CELL_CLASS_LIMIT})),
    };
  });
})()`;
/** The text of the element a page publishes its report in; `null` without one. */
export const publishedExpression = (selector: string) => `(() => {
  ${CUT}
  const element = document.querySelector(${JSON.stringify(selector)});
  return element ? cut(element.textContent, ${PUBLISHED_LIMIT}) : null;
})()`;
/**
 * The storage of the page's origin, never a part of it: a value that is
 * cut is another value, so that an area larger than a browser keeps for a
 * site is not read at all.
 */
export const READ_STORAGE = `(() => {
  const area = (storage) => {
    let left = ${STORAGE_AREA_LIMIT};
    const names = Object.keys(storage);
    if (names.length > ${STORAGE_ENTRIES}) throw new Error('the storage is larger than a browser keeps for a site');
    return names.map((name) => {
      const value = storage.getItem(name) ?? '';
      left -= name.length + value.length;
      if (left < 0) throw new Error('the storage is larger than a browser keeps for a site');
      return { name, value };
    });
  };
  return { local: area(localStorage), session: area(sessionStorage) };
})()`;
// Of a page without a doctype the window scrolls the body: its document's
// element is as high as what lies in it, and may be less than the window (F684).
const READ_METRICS = `({
  iw: innerWidth, ih: innerHeight, ow: outerWidth, oh: outerHeight,
  sy: Math.round(scrollY), sh: (document.scrollingElement || document.documentElement).scrollHeight,
  box: ${READ_SCROLL_BOX},
})`;
/**
 * Which document a page shows: the address it was loaded from, which no
 * script can change afterwards (`history.pushState` changes the address of
 * a page and makes no other document of it), and the moment it began,
 * which no two documents share.
 */
export const READ_SHOWN = `(() => {
  const entry = performance.getEntriesByType('navigation')[0];
  const from = entry && typeof entry.name === 'string' && entry.name !== '' ? entry.name.slice(0, ${ADDRESS_LIMIT}) : null;
  const place = typeof navigation === 'object' ? (navigation?.currentEntry?.index ?? null) : null;
  return { from, born: performance.timeOrigin, place };
})()`;

/** What {@link READ_SHOWN} tells of a document: `place` is where its history entry stands among the site's. */
interface ShownDocument {
  readonly born: number;
  readonly place?: number | null;
}

/** Whether the tab went back between two looks at one document, to an entry the page had given itself. */
const wentBackWithin = (before: ShownDocument, after: ShownDocument): boolean =>
  before.place != null && after.place != null && after.place < before.place;

/** A document the main frame asked for, or shows, and whether an answer to it was heard. */
interface AskedDocument {
  /** Its address, by {@link addressKey}. */
  readonly url: string;
  answered: boolean;
}

/**
 * What `documents` says in place of those that came while the page was read
 * and find no place in it: no address, so that Kage refuses the page, as
 * nobody can say which of them was read (F53).
 */
const UNLISTED_DOCUMENTS = `more than ${String(MAX_PAGE_DOCUMENTS)} documents while the page was read`;
/**
 * Stands for an address a result cannot name, being no address itself: in
 * `documents`, so that Kage refuses the page, and in `opened_tabs`, by
 * {@link nameable}.
 */
const OVERLONG_ADDRESS = `an address of more than ${String(MAX_URL_LENGTH)} characters`;

/**
 * The address of a tab as `opened_tabs` can name it: one too long only with
 * its fragment, which is never sent, goes without it. A longer one is told
 * of in words that end on its origin, for which Kage counts the site as read
 * (F414): `led.rs` of `kage-scheduler` reads them, and
 * `tests/fixtures/opened-tabs.json` holds the two together. The words go
 * without an origin where that is no site's, or too long itself.
 */
export function nameable(address: string): string {
  const named = address.length > MAX_URL_LENGTH ? withoutFragment(address) : address;
  if (named.length <= MAX_URL_LENGTH) {
    return named;
  }
  const url = URL.canParse(named) ? new URL(named) : null;
  // The origin of a `blob:` address is that of the page that made it: nothing was asked there.
  if (url === null || !/^https?:$/.test(url.protocol)) {
    return OVERLONG_ADDRESS;
  }
  const at = `${OVERLONG_ADDRESS} at ${url.origin}`;
  return at.length > MAX_URL_LENGTH ? OVERLONG_ADDRESS : at;
}

/** Two frames of the page, or false at `limitMs`; it waits as {@link WAITS} has it. */
export const readPainted = (limitMs: number) => `new Promise((resolve) => {
  ${WAITS}
  const end = (drawn) => { rest(); resolve(drawn); };
  after(${String(Math.max(0, Math.round(limitMs)))}, () => end(false));
  frame(() => frame(() => end(true)));
})`;

/**
 * How long Chrome may hold back a document that has painted nothing (F421):
 * half a second by its own clock, and room for a slow machine.
 */
const FIRST_PAINT_MS = 650;
/** The longest a step waits for that, whatever the page does. */
const FIRST_PAINT_WAIT_MS = 2000;

/** The longest one look at a page that shows nothing takes, and how long a page may be busy with it. */
const SHOWS_LOOK_MS = 1000;
const SHOWS_BUSY_MS = 2000;

/**
 * Whether the page shows something, or would if it had something to show
 * (F555): it painted, it loaded, or it draws its frames. A browser draws none
 * while a stylesheet the page needs is on its way.
 */
export const readShows = (limitMs: number) => `new Promise((resolve) => {
  let over = false;
  const end = (shows) => { over = true; rest(); resolve(shows); };
  ${WAITS}
  after(${String(limitMs)}, () => end(false));
  frame(() => end(true));
  const look = () => {
    if (over) return;
    const loaded = performance.getEntriesByType('navigation')[0]?.loadEventStart > 0;
    if (loaded || performance.getEntriesByType('paint').length > 0) end(true);
    else after(25, look);
  };
  look();
})`;

/**
 * True as soon as the page has painted something, false once Chrome holds it
 * back no more, `null` after {@link FIRST_PAINT_WAIT_MS} without either. Chrome
 * counts from when it begins to render the page: once the body and its
 * stylesheets come, long after a slow answer began, but before the `load`
 * event. Of a page that still loads, its next frame says that it began. The
 * hold ends with a frame, so one is waited for past it.
 */
export const READ_FIRST_PAINT = `new Promise((resolve) => {
  let rendered = Infinity;
  let over = false;
  const end = (painted) => { over = true; rest(); resolve(painted); };
  ${WAITS}
  after(${String(FIRST_PAINT_WAIT_MS)}, () => end(null));
  frame(() => { rendered = performance.now(); });
  const look = () => {
    if (over) return;
    const loaded = performance.getEntriesByType('navigation')[0]?.loadEventStart || Infinity;
    if (performance.getEntriesByType('paint').length > 0) end(true);
    else if (performance.now() < Math.min(rendered, loaded) + ${String(FIRST_PAINT_MS)}) after(25, look);
    else frame(() => end(false));
  };
  look();
})`;

/**
 * What the hand asks for besides an element by its selector: the link an entry clicks.
 * What follows the prefix is the target (see {@link linkExpression}).
 */
const LINK_PREFIX = 'kage-link:';

/** An address as a link is compared by: without its fragment, and without the slash a path may end on. */
const PLAIN = `(url) => url.origin + url.pathname.replace(/\\/$/, '') + url.search`;

/** Statements that define `leads(url)`: whether an address is the target as a link is compared ({@link PLAIN}). */
const leadsTo = (target: string) => `
  const plain = ${PLAIN};
  const wanted = plain(new URL(${JSON.stringify(target)}));
  const leads = (url) => plain(url) === wanted;
`;

/**
 * An address as the link of an entry is compared by: its origin, its path
 * without the slash it may end on, and its query; no fragment. `null` for
 * what is no address.
 */
export function plainAddress(address: string | null | undefined): string | null {
  try {
    const url = new URL(address ?? '');
    return url.origin + url.pathname.replace(/\/$/, '') + url.search;
  } catch {
    return null;
  }
}

/** Where an anchor leads, as the browser resolved it. An SVG anchor keeps its address in an object. */
const HREF = `(anchor) => new URL(typeof anchor.href === 'string' ? anchor.href : anchor.href.baseVal, document.baseURI)`;

/**
 * Reads the links of a document for a page result: every `a[href]` that
 * leads to an `http` or `https` address, in document order, with whether a
 * reader can see it ({@link SEEN}) and whether it stands in what a site
 * repeats on every page. One evaluation, so that every link is of the same
 * moment. An address longer than a navigation takes is left out: nobody
 * could ask for it.
 */
export const READ_LINKS = `(() => {
  if (!document.documentElement) return { links: [], truncated: false };
  ${SEEN}
  const href = ${HREF};
  const furniture = 'nav, header, footer, aside, [role~="navigation" i], [role~="banner" i], [role~="contentinfo" i], [role~="complementary" i]';
  ${CUT}
  const links = [];
  let left = ${LINKS_LIMIT};
  let truncated = false;
  for (const anchor of document.querySelectorAll('a[href]')) {
    let url;
    try { url = href(anchor); } catch (error) { continue; }
    if ((url.protocol !== 'http:' && url.protocol !== 'https:') || url.href.length > ${MAX_URL_LENGTH}) continue;
    if (links.length === ${MAX_PAGE_LINKS}) { truncated = true; break; }
    const text = cut((anchor.textContent || '').replace(/\\s+/g, ' ').trim(), ${LINK_TEXT_LIMIT}).trimEnd();
    const rel = (anchor.getAttribute('rel') || '').toLowerCase().split(/\\s+/).filter(Boolean)
      .slice(0, ${LINK_REL_TOKENS}).map((token) => cut(token, ${LINK_REL_TOKEN_LIMIT}));
    left -= url.href.length + text.length + rel.join('').length;
    if (left < 0) { truncated = true; break; }
    links.push({
      url: url.href,
      text,
      rel,
      visible: boxes(anchor).length > 0,
      furniture: anchor.closest(furniture) !== null,
    });
  }
  return { links, truncated };
})()`;

/**
 * Finds the link a reader would click to get to the target, and gives the
 * box to aim at: of the anchors a reader can see ({@link SEEN}) that lead
 * on in this tab (not a download, not another window), the first to
 * that address ({@link leadsTo}); and of its boxes the largest. A link that
 * runs over two lines has two boxes, and the rectangle around both holds
 * text that is no part of it.
 */
function linkExpression(target: string): string {
  return `(() => {
    if (!document.documentElement) return null;
    ${SEEN}
    ${leadsTo(target)}
    const href = ${HREF};
    const base = document.querySelector('base[target]');
    const here = (anchor) => {
      const name = (anchor.getAttribute('target') || (base && base.getAttribute('target')) || '').toLowerCase();
      return !anchor.hasAttribute('download') && ['', '_self', '_top', '_parent'].includes(name);
    };
    for (const anchor of document.querySelectorAll('a[href]')) {
      let url;
      try { url = href(anchor); } catch (error) { continue; }
      if (!leads(url) || !here(anchor)) continue;
      const seen = boxes(anchor);
      if (seen.length === 0) continue;
      const box = seen.reduce((best, rect) => (rect.width * rect.height > best.width * best.height ? rect : best));
      return { x: box.x, y: box.y, width: box.width, height: box.height };
    }
    return null;
  })()`;
}

/** Whether what lies at a point of the viewport is a link the entry may click ({@link leadsTo}), or a part of one. */
function linkAtExpression(target: string, at: Point): string {
  return `(() => {
    ${leadsTo(target)}
    const href = ${HREF};
    const hit = document.elementFromPoint(${Math.round(at.x)}, ${Math.round(at.y)});
    const anchor = hit && typeof hit.closest === 'function' ? hit.closest('a[href]') : null;
    if (!anchor) return false;
    try { return leads(href(anchor)); } catch (error) { return false; }
  })()`;
}

/**
 * What the tab holds before the page that is open, as far as the page can
 * say without moving. The Navigation API lists the entries of the page's
 * own origin around the open one, with their addresses: `before` holds
 * those before it, the oldest first, without their fragments. An entry of another origin is not
 * listed, and the address of one whose document hides its referrer is
 * `null`. `listed` is how many entries the API lists and `total` how many
 * the tab has in all. `api` is false in a browser without the Navigation
 * API, which then knows the number only.
 */
export const READ_TAB = `(() => {
  const total = history.length;
  try {
    const api = globalThis.navigation;
    if (api && typeof api.entries === 'function' && api.currentEntry && api.currentEntry.index >= 0) {
      const entries = Array.from(api.entries());
      const before = entries.slice(0, api.currentEntry.index).slice(-${TAB_ENTRIES})
        .map((entry) => (typeof entry.url === 'string' ? entry.url.split('#', 1)[0].slice(0, ${TAB_ADDRESS_LIMIT}) : null));
      return { api: true, total, listed: entries.length, before };
    }
  } catch (error) {}
  return { api: false, total, listed: 0, before: [] };
})()`;

/** What a page can say of the history of its tab without moving in it. */
export interface TabHistory {
  /** Whether the browser has the Navigation API. */
  readonly api: boolean;
  /** How many entries the tab has in all, before and after the open one. */
  readonly total: number;
  /** How many of them the Navigation API lists: those of the open page's origin around it. */
  readonly listed: number;
  /** The addresses of the listed entries before the open one, the oldest first; `null` for one that is kept back. */
  readonly before: readonly (string | null)[];
}

/**
 * How many entries a persona goes back at most to find a page in its tab,
 * found out without moving wherever the browser can say (follow-up F28).
 *
 * The Navigation API names the entries of the open page's origin. An entry
 * it does not name (one of another origin, or one whose document hides its
 * address) can only be looked at by going there, and so can every entry in
 * a browser without that API. Nobody goes looking for a page the tab never
 * showed, so an entry without a name is only tried when a document at that
 * address was loaded in this tab. (Chrome keeps the blank page a tab began
 * with as an entry, which is where a search through unnamed entries ends.)
 *
 * @param wanted the page, as {@link plainAddress} writes it.
 * @param reach how many entries back the request allows.
 * @param shown whether the tab was ever answered with a document at that address.
 * @returns 0 when the tab does not hold the page within reach, and then
 *   nothing moves. Otherwise the number of entries to go back, looking at
 *   the address after each one and staying at the first that is the page.
 */
export function entriesToGoBack(
  tab: TabHistory,
  wanted: string,
  reach: number,
  shown: boolean,
): number {
  if (reach <= 0) {
    return 0;
  }
  if (!tab.api) {
    return shown && tab.total > 1 ? reach : 0;
  }
  const named = Math.min(reach, tab.before.length);
  let hidden = false;
  for (let back = 1; back <= named; back += 1) {
    const address = tab.before[tab.before.length - back] ?? null;
    if (address === null) {
      hidden = true;
    } else if (plainAddress(address) === wanted) {
      // The nearest entry with that address; a hidden one before it is
      // looked at on the way.
      return back;
    }
  }
  const unnamed = Math.max(0, tab.total - tab.listed);
  if (!shown || (!hidden && (named === reach || unnamed === 0))) {
    // Every entry within reach has a name and none is the page, or the tab
    // never showed it.
    return 0;
  }
  return Math.min(reach, tab.before.length + unnamed);
}

/** The most scripts of a page whose addresses are kept. */
const SCRIPTS_LIMIT = 4000;
/** Longest media type and request method kept of a response: more than any registered one has. */
const NAME_LIMIT = 255;

interface RecordedXhr {
  readonly url: string;
  readonly method: string;
  readonly kind: XhrKind;
  readonly status: number;
  readonly contentType: string | null;
  /** The beginning of the body, as much as the request's filters ask for. */
  body: Uint8Array | null;
  size: number;
  /** Whether the page had more responses before it than any filter keeps: it is only counted. */
  readonly beyond: boolean;
}

/** What is known about the document a page shows, filled in by listeners while it loads. */
interface DocumentState {
  response: DriverResponse | null;
  /**
   * The address of a document that is shown although no response of this
   * flow came with it: the browser kept it from before the flow and
   * brought it back. `null` for every other document.
   */
  restored: string | null;
  started: number;
  ttfb: number | null;
  domContentLoaded: number | null;
  load: number | null;
  /**
   * How long its load is still waited for, in ms ({@link PageSession.whole}),
   * by all waits together; 0 once it was, as long as it is, or once a
   * `wait_for` of the caller's found on it what it asked for: the page is
   * ready by the caller's own word.
   */
  loadPatience: number;
  scriptUrls: Set<string>;
  xhr: RecordedXhr[];
  /** How many bytes the kept bodies have at most; no number while nobody counted them. */
  bytes: number;
  bodies: Promise<void>[];
  /** The stretches of the context's log written while this was the document the tab was on. */
  console: LogSpan[];
  /**
   * Whether a document came with this state: an answer that holds one, or
   * a page the browser brought back. Until then, and for good where none
   * comes, the tab shows the page before: what is read of it is another
   * page's than the one a capture of this state names. A redirect that
   * leaves a document (a challenge that resolved itself) takes nothing
   * back: the tab shows that document until the next one is there.
   */
  held: boolean;
  /** The last answer that held one, `null` while none came: the page shown while a redirect is under way. */
  shownBy: DriverResponse | null;
  /** How often what came with this state was dropped, as another page than the one it came to took it over. */
  turn: number;
  /** The address of a file the browser saves that a load of this state was answered with: no page comes of it. */
  file: string | null;
  /** The driver's id of that file; `null` until the driver reports it. */
  fileId: string | null;
  /**
   * The page a plain navigation showed when the next answer came, with all
   * that was known of it: where that answer is a file, the tab still shows
   * the page, and the state is the page's again (the review of #119).
   */
  before: ShownBefore | null;
  /** The address of the file the page sent the tab to last and stayed, the file being saved. */
  savedAt: string | null;
  /** Whether the page sent the tab to what is no web address, as far as the driver tells (F290). */
  openedApp: boolean;
  /** Whether it did so by an address that redirected there, which Firefox's driver tells (F690). */
  appByRedirect: boolean;
  /** Since when the page loads no further though it had no `load`; `null` while it may ({@link PageSession.loadsNoFurther}). */
  restsSince: number | null;
  /**
   * How many documents the tab had asked for when it was last known to show
   * the page of {@link response}; `null` until the browser shows it. While
   * no more are asked for, a download is none the tab was sent to.
   */
  settled: number | null;
  /** Whether the proxy asked for credentials on the way to this document. */
  proxyChallenged: boolean;
  /**
   * Where the tab was last sent while this document was open: the address
   * of a request for a new document of the main frame, or the `Location`
   * of a redirect it was answered with (F102). When the browser could not
   * load it, the tab shows the browser's own error page and this is where
   * the page went.
   */
  sentTo: string | null;
  /**
   * The address of the document the tab showed when it was sent on to this
   * one (a `goto`, a click that asked for a new document); `null` where
   * unknown, and once the persona went back from it. A redirect's hop names
   * where it sent the tab only for that page (review of #95).
   */
  sentFrom: string | null;
  /**
   * The request a load of a typed address began with in this state, known
   * by that address: the page before may send the tab on meanwhile. The
   * address itself while it was not asked yet, `undefined` where no load
   * began (the third and fourth reviews of #112).
   */
  loadAsked: DriverRequest | string | undefined;
  /** The answer the state held as that request went out (F261). */
  loadFrom: DriverResponse | null;
  /**
   * A flow's `goto` the browser broke off at an answer that holds no page
   * (a `204` or `205`, or a `304` it kept no page for; QA round four,
   * b85-01): the step went where it was sent, and a capture reports that
   * answer as a typed address's, as it was when the `goto` ended. `null`
   * once a response came after it, once the tab shows another address
   * than it did then, and for every other document.
   */
  brokenOff: BrokenOff | null;
}

/** What a state said of the page the tab shows before the answer to where that page sent it. */
type ShownBefore = Pick<
  DocumentState,
  | 'response'
  | 'shownBy'
  | 'turn'
  | 'xhr'
  | 'bodies'
  | 'scriptUrls'
  | 'console'
  | 'domContentLoaded'
  | 'load'
>;

/** An XHR or fetch a page asked for: whose it is, and what of it was recorded there. */
interface Asker {
  state: DocumentState;
  turn: number;
  readonly records: { readonly xhr: RecordedXhr; readonly body: Promise<void> }[];
  /**
   * How many answers each filter wanted to what was asked between the same
   * two moves of the tab. These records stay with one page, whichever it
   * turns out to be: once a filter has its number of them, no later one
   * finds a place.
   */
  readonly wanted: Map<XhrCapture, number>;
}

/**
 * Where the tab was when its address changed: how far the context's log
 * was, and how many requests and scripts the open document's state had.
 */
interface Move {
  readonly log: number;
  readonly asked: number;
  readonly scripts: number;
}

/**
 * A flow's `goto` the browser broke off at an answer that holds no page,
 * as it stood when the step ended (the reviews of #106). Kept, not looked
 * up again: the tab still shows the page before, whose own navigations
 * change what the session would find later.
 */
interface BrokenOff {
  /** The driver's words. */
  readonly error: NavigationError;
  /** The address the `goto` asked for, without its fragment: the page's `url`. */
  readonly url: string;
  /** The address that answered, without its fragment: the page's `final_url`. */
  readonly at: string;
  /** The head of a `304` the browser kept no page for (Chrome's); `null` where the driver named the answer. */
  readonly head: ShownHead | null;
  /**
   * The last response the driver named for the `goto`: the `204` or `205`,
   * the redirect before Chrome's unkept `304`, `null` for none. Kept: one
   * of the page before's own navigations may take the state over later.
   */
  readonly response: DriverResponse | null;
  /** The redirects only the driver's debugger saw on the way, as they were when the step ended. */
  readonly unanswered: readonly RedirectHop[];
  /** The address the tab showed when the step ended, without its fragment. */
  readonly shownAt: string;
}

/** Whether a state is a redirect's hop: answered with a redirect the browser follows, never a document the tab showed. */
const isRedirectHop = (state: DocumentState): boolean =>
  state.response !== null && isFollowed(state.response);

/**
 * Whether a state holds no document of its own yet: a navigation under
 * way that no response answered, a redirect's hop, or a `goto` answered
 * with no page. Whatever comes to the page meanwhile is the page the tab
 * still shows, never the document that is on its way (review of #106).
 */
const holdsNoDocument = (state: DocumentState): boolean =>
  state.brokenOff !== null ||
  isRedirectHop(state) ||
  (state.response === null && state.restored === null);

const newDocument = (restored: string | null = null): DocumentState => ({
  response: null,
  restored,
  started: Date.now(),
  ttfb: null,
  domContentLoaded: null,
  load: null,
  scriptUrls: new Set(),
  xhr: [],
  bytes: 0,
  bodies: [],
  console: [],
  held: restored !== null,
  shownBy: null,
  turn: 0,
  file: null,
  fileId: null,
  before: null,
  savedAt: null,
  openedApp: false,
  appByRedirect: false,
  restsSince: null,
  settled: null,
  loadPatience: ARRIVAL_LOAD_MS,
  proxyChallenged: false,
  sentTo: null,
  sentFrom: null,
  loadAsked: undefined,
  loadFrom: null,
  brokenOff: null,
});

/** All a state says of the page the tab shows, as it is now; `null` while no document came with it. */
const shownBefore = (state: DocumentState): ShownBefore | null =>
  state.shownBy === null
    ? null
    : {
        response: state.shownBy,
        shownBy: state.shownBy,
        turn: state.turn,
        xhr: [...state.xhr],
        bodies: [...state.bodies],
        scriptUrls: new Set(state.scriptUrls),
        console: [...state.console],
        domContentLoaded: state.domContentLoaded,
        load: state.load,
      };

const withoutFragment = (url: string) => url.split('#')[0] ?? '';

/**
 * Whether an address is a page the browser shows in place of a document it
 * could not load: Chrome's `chrome-error://chromewebdata/`, Firefox's
 * `about:neterror` and its kin. Such a page is the browser's, never the
 * site's (F102).
 */
export function isBrowserErrorPage(url: string): boolean {
  return /^(chrome-error:|about:(neterror|certerror|blocked|tabcrashed))/i.test(url);
}

/**
 * The address of the document a tab shows. Firefox keeps the address the
 * tab was sent to in `location` while it shows its own error page there,
 * and only the document's URI says what it is (`about:neterror?...`,
 * F167); Chrome's error page has an address of its own.
 */
export const READ_DOCUMENT_URI = `document.documentURI.slice(0, ${ADDRESS_LIMIT})`;
/** The address of the open page as the page itself has it. */
export const READ_ADDRESS = `location.href.slice(0, ${ADDRESS_LIMIT})`;

/**
 * How often a load whose document was answered with an error status looks
 * whether the browser shows its own error page in its place (F189).
 */
const ERROR_PAGE_LOOK_MS = 100;

/** How long the browser is given to say whether a selector is one. */
const SELECTORS_LOOK_MS = 2000;

/**
 * How long a page that opened an app's link before its `load` has to stay
 * as it is to count as loaded (F290). Such a page often goes on to a web
 * page a moment later, where no app opened, and that one is waited for.
 */
const APP_LINK_HOLD_MS = 3000;

/**
 * Whether a failed request was for an app's link, a frame's too (F474): the
 * browser shows the other addresses that are not the web's by itself.
 */
const opensApp = (failed: DriverRequest): boolean =>
  failed.isNavigationRequest() && !/^(?:https?|about|blob|data):/i.test(failed.url());

/** How long a page may take to say that it got a step's input, and the rest between two looks (F413). */
const INPUT_SEEN_MS = 1000;
const INPUT_LOOK_MS = 50;

/**
 * How far a page has loaded, or that a service worker serves it: Firefox's
 * driver tells of what such a worker holds back only once it answered.
 */
const STATE_UNLESS_SERVED = `navigator.serviceWorker?.controller ? 'served' : document.readyState`;

/**
 * How long what the driver tells of an answer only once its whole body is
 * there is waited for when the request's time is over (F276): one that is
 * there answers in a moment.
 */
const WHOLE_GRACE_MS = 250;

/**
 * How often a read that holds for the document the tab waits for looks
 * whether it came, on an engine whose reads the page before answers (F235).
 */
const HOLD_LOOK_MS = 20;

/**
 * How long a request that is over waits for the browser to stop what its
 * tab still loads (F261). It answers in milliseconds; one that does not
 * costs the tab, never the request.
 */
const STOP_LIMIT_MS = 1000;

/** A load that ended on the browser's own error page in place of an error answer. */
const SHOWS_ERROR_PAGE = Symbol('shows its own error page');

/**
 * The address an error page of Firefox's names as the one it could not
 * load (`about:neterror?e=...&u=<address>`); `null` for any other page.
 */
export function errorPageTarget(documentUri: string): string | null {
  if (!isBrowserErrorPage(documentUri)) {
    return null;
  }
  const query = documentUri.split('?')[1] ?? '';
  for (const pair of query.split('&')) {
    const [key, value] = pair.split('=');
    if (key === 'u' && value !== undefined && value !== '') {
      try {
        return decodeURIComponent(value);
      } catch {
        return null;
      }
    }
  }
  return null;
}

/**
 * Where a response of a redirect's status points, whether or not a browser
 * follows it ({@link isFollowed}): what a hop of the chain is described by.
 */
const redirectTarget = (response: DriverResponse): string | null => {
  const status = response.status();
  const location = response.headers()['location'];
  if (status < 300 || status > 399 || location === undefined) {
    return null;
  }
  try {
    return new URL(location, response.url()).href;
  } catch {
    return location;
  }
};

/** The statuses Chrome and Firefox follow a `Location` of (both measured on the pinned builds). */
const FOLLOWED = new Set([301, 302, 303, 307, 308]);

/**
 * Whether the browser follows a response to another address. Any other, a
 * redirect's status with an empty `Location` or a `300` with one among
 * them, it shows as the document, or an error page in its place: nothing
 * of where it points was asked (the third and fourth reviews of #112).
 */
const isFollowed = (response: DriverResponse): boolean =>
  FOLLOWED.has(response.status()) && (response.headers()['location'] ?? '').trim() !== '';

/** The addresses a browser shows by itself, or never lets a site send it to: no app opens for them. */
const NO_APP = /^(?:https?|about|blob|chrome|data|file|ftp|javascript|resource|view-source):/i;

/** Whether an address is an app's (`mailto:`, `tel:`). */
const isAppAddress = (to: string | null): boolean =>
  to !== null && /^[a-z][a-z0-9+.-]*:/i.test(to) && !NO_APP.test(to);

/**
 * Whether a redirect leads to an app (`mailto:`, `tel:`). Where a page that
 * is open sent its tab there, the tab keeps it, as with a plain link.
 */
const leadsToApp = (response: DriverResponse): boolean =>
  isFollowed(response) && isAppAddress(redirectTarget(response));

/** How the browsers name an error answer that they would have to save as a file. */
const UNSAVED = /\b(?:ERR_INVALID_RESPONSE|NS_ERROR_NET_ERROR_RESPONSE)\b/;

/**
 * Kage tells the site's own answer by these words, over plain `http` too
 * (`NOT_SAVED` in kage-scheduler's `verdicts.rs`).
 */
const NOT_SAVED = 'the browser saves no file that came with an error';

/** Whether an answer names itself a file to save. */
const isAttachment = (response: DriverResponse): boolean =>
  /^\s*attachment\b/i.test(response.headers()['content-disposition'] ?? '');

const isClientError = (response: DriverResponse): boolean =>
  response.status() >= 400 && response.status() <= 499;

/**
 * What a load came to that failed at a `4xx` the browser would have to save
 * as a file: neither browser saves one that came with an error, nor shows
 * it, and each has its own name for that (F704). `null` for any other. An
 * answer that names no file, and is one by its type alone, has to say that
 * there is something in it: an empty one may be a proxy's, sent in the site's
 * place, and neither browser tells the two apart.
 */
function unsavedFile(
  response: DriverResponse | null,
  failure: NavigationError,
): NavigationError | null {
  if (
    response === null ||
    !isClientError(response) ||
    (failure.code !== 'navigation_failed' && failure.code !== 'aborted')
  ) {
    return null;
  }
  if (failure.message.startsWith(NOT_SAVED)) {
    return failure;
  }
  const headers = response.headers();
  const said = `${failure.message} ${response.request().failure()?.errorText ?? ''}`;
  if (
    isAttachment(response)
      ? !UNSAVED.test(said) && !said.includes('NS_BINDING_ABORTED')
      : !UNSAVED.test(said) || !(Number(headers['content-length']) > 0)
  ) {
    return null;
  }
  return {
    code: 'navigation_failed',
    message: `${NOT_SAVED} (${response.status()})`,
    net_error: null,
  };
}

/**
 * What a click came to that led to an error answer that names a file, where
 * the browser stays on the page it shows (Firefox; F735). A `4xx` has the words
 * of {@link unsavedFile}, also an empty one: no page stands in its place.
 */
const refusedFile = (response: DriverResponse): NavigationError => ({
  code: 'navigation_failed',
  message: isClientError(response)
    ? `${NOT_SAVED} (${response.status()})`
    : `the browser could not load ${response.url()}: it answered ${response.status()} with a file`,
  net_error: null,
});

/** A navigation that failed, and what is known of the page the tab goes on with (F300). */
interface Failure {
  /** When the browser's error page is due no more: a tab that does not show it by then keeps its page. */
  readonly settles: number;
  /** Whether the tab was seen to show that page. */
  shown: boolean;
  /** The browser's name for more redirects than it follows, where that is why. */
  readonly loop: string | null;
}

/** What Chrome and Firefox name a load whose redirects they followed no further. */
const REDIRECT_LOOP = /ERR_TOO_MANY_REDIRECTS|NS_ERROR_REDIRECT_LOOP/;

/** A failure the driver names `name`, as of now. */
const failureOf = (name: string): Failure => ({
  settles:
    Date.now() +
    (MAY_KEEP_PAGE.test(name) || name.includes(HEAD_CAME)
      ? ERROR_PAGE_UNLIKELY_MS
      : ERROR_PAGE_DUE_MS),
  shown: false,
  loop: REDIRECT_LOOP.exec(name)?.[0] ?? null,
});

/** Whether the document has an element. */
const existsExpression = (selector: string): string =>
  `document.querySelector(${JSON.stringify(selector)}) !== null`;

/** Which of `selectors` the browser takes for CSS. Asks nothing of the page it is read on. */
const takesExpression = (selectors: readonly string[]): string =>
  `(${JSON.stringify(selectors)}).map((selector) => { try { document.createDocumentFragment().querySelector(selector); return true; } catch { return false; } })`;

/** Where a redirect hop pointed, resolved against its address; `null` without one. */
const targetOf = (hop: RedirectHop | null): string | null => {
  if (hop?.location == null) {
    return null;
  }
  try {
    return new URL(hop.location, hop.url).href;
  } catch {
    return hop.location;
  }
};

/**
 * The address a state's document was loaded from, without its fragment;
 * `null` for a state without a document, a `goto` answered with no page
 * among them: the tab never showed that answer, and the page it shows at
 * that address, if any, is another document (review of #106).
 */
const loadedFrom = (state: DocumentState): string | null =>
  state.brokenOff !== null
    ? null
    : state.response !== null
      ? withoutFragment(state.response.url())
      : state.restored;

const emptyObservation: PageObservation = {
  title: null,
  text: null,
  scriptUrls: [],
  frameUrls: [],
};

/** What is said of a challenge where none was waited for. */
const NO_WAIT: ChallengeWait = { marker: null, resolved: null, waitedMs: 0 };

/** How a capture's files are named. */
interface CaptureNames {
  readonly prefix: string;
  readonly stamp: string;
}

/** What came of a way back in the tab. */
type WentBack =
  /** The page before is there and has loaded. */
  | 'arrived'
  /** The tab has no entry before the open one. */
  | 'nowhere'
  /** The tab has one, and went nowhere all the same. */
  | 'stayed'
  /** The tab did not go back: the page it was on its way to came instead (F734). */
  | 'overtaken'
  /** The browser asked for the page before and got no answer in time. */
  | 'unanswered'
  /** The page before came and did not finish loading in time. */
  | 'unfinished';

/** How the scrolling of a navigation ended, for its report. */
interface ScrollReport {
  readonly reached: number | null;
  readonly endedBy: ScrollEnd;
}

/**
 * A page that was asked for by a click or a key did not come in time.
 * Named as the drivers name their own timeouts, so that every engine
 * classifies it like one of those.
 */
class ArrivalTimeout extends Error {
  override readonly name = 'TimeoutError';
}

/**
 * A click on a link was answered, and the answer became no page. Worded as
 * the drivers word a navigation that turns into a download, so that every
 * engine classifies it like one of those: `aborted`.
 */
class NoPage extends Error {
  override readonly name = 'NoPage';

  constructor() {
    super('the link led to no page: a download is starting, or the answer held no document');
  }
}

/**
 * A click on a link was answered with no content (204, 205): the browser
 * stays on the page it showed, no navigation follows, and the answer's
 * status is the result's (F116, crawl-02). Reported as `aborted`, as a
 * typed address answered so is.
 */
class NoContent extends Error {
  override readonly name = 'NoContent';

  /** How the click was come to, filled in by the caller that made it. */
  entry: EntryReport | null = null;

  constructor(
    readonly status: number,
    /** The `Referer` the browser sent with the click. */
    readonly referer: string | null,
  ) {
    super(`the link was answered with no content (${status}): the tab stays on the page it showed`);
  }
}

/** The status of an answer with no content (204, 205), or `null`. */
const noContentStatus = (response: DriverResponse | null): number | null => {
  const status = response?.status() ?? null;
  return status === 204 || status === 205 ? status : null;
};

/** Counts the times of a document from another moment than the one it was first noted at. */
function countFrom(state: DocumentState, moment: number): void {
  const later = moment - state.started;
  state.started = moment;
  for (const mark of ['ttfb', 'domContentLoaded', 'load'] as const) {
    const time = state[mark];
    if (time !== null) {
      state[mark] = Math.max(0, time - later);
    }
  }
}

/** What a still visit needs to be reported: its seed. */
interface StillVisit {
  readonly seed: string;
}

/**
 * Takes a still visit: the request's seed, or one drawn as for every other
 * behavior. The contract refuses a still visit that also asks for input;
 * the engine refuses it again, so that no caller that skipped the contract
 * gets a hand it did not ask for, nor a still visit that ignored part of
 * what it asked.
 *
 * @throws {EngineError} `invalid_request`, naming every field a still visit cannot have.
 */
function stillVisit(behavior: BehaviorOptions): StillVisit {
  const conflicts = stillConflicts(behavior);
  if (conflicts.length > 0) {
    throw new EngineError(
      'invalid_request',
      conflicts
        .map((conflict) => `${['behavior', ...conflict.path].join('.')}: ${conflict.message}`)
        .join('; '),
    );
  }
  return { seed: behavior.seed ?? randomBytes(32).toString('hex') };
}

/** The counts of a visit that sent no input at all. */
const noInput = (): BehaviorCounts => ({
  moves: 0,
  positions: 0,
  overshoots: 0,
  clicks: 0,
  notches: 0,
  keys: 0,
  typos: 0,
  wanders: 0,
});

/**
 * One open persona context as both engines run it: navigation with its
 * captures, the behavior engine, flows, state export and import, and the
 * self-test (spec §10.2 to §10.5).
 *
 * Everything that differs between Chrome and Firefox is behind
 * {@link SessionDriver}; everything here is the same code for both, which
 * is what keeps the engines' results comparable.
 */
/** The persona's look at a tab the page opened (F280, F533). */
interface EmptyTabLook {
  /** Whether the persona is on its way back: the browser was told to put the page in front. */
  over: boolean;
  /** Settles once the browser has answered that. */
  readonly ended: Promise<void>;
  /** Ends it at once. */
  readonly end: () => void;
}

/**
 * The tabs the page of a flow opened (F184), or the page of a visit since
 * the persona saw a consent dialog there (F338).
 */
interface FlowTabs {
  /** Those the persona was put back in front of. */
  readonly fronted: Set<DriverTab>;
  /** Those a step has reported. */
  readonly reported: Set<DriverTab>;
  /** Those the browser told of, the ones that closed again included (F553). */
  readonly told: Set<DriverTab>;
  /** How many the browser began to open for the flow. */
  begun: number;
  /** Whether one the persona looks at is in front of the page, as far as anybody asked the page since (F280). */
  covered: boolean;
  /** How many windows the browser had begun to open when the page was last seen to have the keys (F282). */
  comings: number;
  /** The look at such a tab that goes on. */
  look: EmptyTabLook | null;
  /** Whether the browser did not put the page in front after the last look. */
  refused: boolean;
  /** How many looks began since the page last kept the focus. */
  looks: number;
  /** How long the next look takes. */
  readonly drawLook: () => number;
  /** The stream of the looks, which the hand draws from too for what it does because it was away. */
  readonly random: () => SeededRandom;
  /** Whether anything was drawn from that stream. */
  readonly drawn: () => boolean;
  /** Hears that the persona is back at its page. */
  readonly back: () => void;
  /** What the hand waits for while one is in front of the page. */
  readonly lifted: () => Promise<unknown>;
  /** Closes something of the browser's own that keeps the page from the keys: see {@link closeByHand}. */
  readonly closeByHand: (what: InTheWay) => Promise<boolean>;
  /** The closing by hand that goes on, of a file window or of a message: one at a time, as a second key would be the page's (F292, F390). */
  closing: Promise<unknown> | null;
  /** Has the persona close the dialog the page stands still behind, in the name of the request (F579). */
  readonly closeStill: () => void;
  /** How often that was begun since the last step did. */
  stills: number;
  /** Whether a message of the browser's own stayed over the page of a visit: no more is tried then (F476). */
  messageStays: boolean;
  /**
   * Whether a page of the flow, or a frame in it (F474), opened an app's
   * link, as Chrome announces it: its question may lie over the tab from then
   * on, whatever page comes (F413).
   */
  openedApp: boolean;
}

export class PageSession {
  /** The open tab's use by the request it was given to last (F252). */
  private use: TabUse;
  /** Filters whose XHR bodies are read while a page loads. */
  private filters: readonly XhrCapture[] = [];
  /** The persona's mouse and keyboard, behind the gate of the requests' and steps' grants (input-01). */
  private input: GatedInput | null = null;
  private profile: MotorProfile | null = null;
  private tempo: Tempo | null = null;
  /**
   * The documents a flow has left, by the address each was loaded from
   * (without its fragment); `null` outside a flow. A page the browser
   * brings back out of its back/forward cache comes without a response:
   * its state is found here, so that a capture reports its own status,
   * headers and requests and not those of the page that was left
   * (follow-up F21).
   */
  private remembered: Map<string, DocumentState> | null = null;
  /** The pages captures read, each until its capture ends: they keep their bodies, wherever the tab goes. */
  private readonly captured = new Set<{ readonly page: DocumentState; over: boolean }>();
  /** What the filters wanted of what was asked since the tab last moved: see {@link Asker}. */
  private wanted = new Map<XhrCapture, number>();
  /**
   * Whether the next document replaces what was collected. A plain
   * navigation keeps collecting across the documents it passes through (a
   * challenge page and the page behind it are one visit); a click that
   * leaves a page starts anew.
   */
  private freshOnNavigation: 'never' | 'once' | 'always' = 'never';
  /**
   * How many documents the tab has asked for. A way back that is not the
   * driver's returns before the browser has an answer; a request that went
   * out since says that one is on its way (follow-up F38).
   */
  private documentsAsked = 0;
  /**
   * The addresses the main frame asked for as documents since the request
   * began, in order, the same one twice in a row kept once: what a page
   * result names in `documents`, so that Kage judges every address the
   * browser asked the site for, and none that only a script wrote into the
   * address bar (F53).
   */
  private documentsSince: AskedDocument[] = [];
  /** The document each request of the main frame asked for, to note its answer. */
  private readonly documentOf = new WeakMap<DriverRequest, AskedDocument>();
  /** Whether the tab asked for more documents since the request began than are kept. */
  private documentsCut = false;
  /**
   * Where the document a capture reads stands in {@link documentsSince},
   * while it is read; `null` else. None gives way to the next one from
   * there on: any of them may be the one that was read.
   */
  private readingFrom: number | null = null;
  /** Whether more documents came since {@link readingFrom} than a result names. */
  private readingCut = false;
  /**
   * Whether an entry is on its way to the click that asks for the target
   * (F53). What the browser asks the site for on the way back to the page
   * that holds the link is listed, since only the browser knows what an
   * entry of its history asks for.
   */
  private entering = false;
  /**
   * The addresses of the documents this tab was answered with, as
   * {@link plainAddress} writes them, the latest last: what the tab can
   * hold at all. Kept short; a page from long ago is out of reach anyway.
   */
  private readonly shown = new Set<string>();
  /**
   * The name the open tab was last used under (F96): a crawl's, which its
   * navigations share; `null` for nobody's, after a request that named none.
   */
  private tab: string | null = null;
  /** Whether a request has run in the open tab. The tab a context began with is fresh. */
  private tabUsed = false;
  /**
   * Why the open page answers no read, once it stopped answering: its
   * renderer crashed, or a read outlasted the limit (F103). Every later
   * read of it fails at once, and the next request takes a fresh tab.
   */
  private unanswering: Unanswering | null = null;
  /** What took the open tab away, once it closed ({@link PageSession.whatWent}). */
  private gone: Promise<string> | null = null;
  /** Ends each rest under way on the open tab ({@link PageSession.rest}). */
  private readonly resting = new Set<() => void>();
  /**
   * The navigation that was answered and whose document the tab neither
   * shows nor has to its end (F261): Firefox names an answer before it has
   * enough of it to show, and goes on showing the page before, which
   * answers its reads. Not the document's: a flow's last look gives that of
   * the page the tab shows.
   */
  private unshown: Sending | null = null;
  /**
   * An answer that came and that Firefox does not show yet, nor its own page
   * in place of an error, and until when that is waited for (F726, F727).
   * Its driver may call the request finished before, or failed.
   */
  private answerDue: { readonly request: DriverRequest; readonly until: number } | null = null;
  /**
   * The navigation of the main frame the tab waits for (QA round four,
   * flow-01): a request for a new document was asked, and neither it nor a
   * redirect's next hop of it has been answered, failed, finished, or
   * turned into a download. `null` while the tab waits for none.
   */
  private sending: Sending | null = null;
  /**
   * The navigation the tab still waited for as a way back began, until that
   * is over. The driver may tell its redirects only then, or later still
   * (Chrome's tells a hop once it was let on or failed): they say nothing
   * of the page that comes back (F351, F353).
   */
  private leaving: Leaving | null = null;
  /** The navigations a way back left for good, by the request each began with. */
  private readonly leftBehind = new WeakSet<DriverRequest>();
  /** The latest requests for a document of the tab that failed, the last one last. */
  private failedLoads: FailedLoad[] = [];
  /** The request before one whose driver does not say that a redirect led to it (F351). */
  private readonly ledFrom = new WeakMap<DriverRequest, DriverRequest>();
  /** The failed loads whose last hop was told since. */
  private readonly toldLast = new WeakSet<DriverRequest>();
  /**
   * Whether the latest navigation of the main frame failed, the browser
   * showing its own page for it or about to, however late (F261). Firefox
   * may keep the page instead ({@link PageSession.failure}).
   */
  private loadFailed = false;
  /** The latest request for a document of the tab that failed on the network, answered or not (F516). */
  private cutShort: { readonly request: DriverRequest; readonly name: string | null } | null = null;
  /**
   * That failure, for what reads the page: `null` for none, once the tab is
   * seen to keep its page all the same, and for the next request (F300).
   */
  private failure: Failure | null = null;
  /** The request the tab waits for no more, though the driver said nothing of how it ended (F300). */
  private silent: DriverRequest | null = null;
  /** The first request of a typed load that ran out of the time its request gave it (F261). */
  private overdue: DriverRequest | null = null;
  /** Whether no request has the open tab: the one it was given is over (F261). */
  private idle = false;
  /** The stop of a load that was younger than its time when its request was over (F261). */
  private lateStop: NodeJS.Timeout | undefined;
  /** The stops under way (F261). */
  private readonly stopping = new Set<Promise<void>>();
  /** Whether the context was closed. */
  private closed = false;
  /**
   * Whether the next request is given a fresh tab, whatever it names (F261):
   * a load of the tab was stopped while Chrome waited for its document, as
   * a tab that waits for one is replaced anyway (Firefox's answers reads
   * meanwhile and is kept), or a stop was not confirmed, in either engine,
   * and may still come.
   */
  private tabSpent = false;
  /**
   * Why the page answers no read while the tab waits for the navigation of
   * {@link PageSession.sending}: its document did not come in time. Chrome
   * answers no read of a tab between two documents until the next one comes,
   * so this is no stuck renderer: every read fails at once until that
   * navigation ends, and the page is not given up for it (flow-01).
   */
  private waitedFor: {
    readonly chain: DriverRequest;
    /** The address named: the chain's last hop by then. */
    readonly address: string;
    readonly why: Unanswering;
  } | null = null;
  /**
   * While a request runs, until when it may read: a read that waits for
   * the tab's next document waits no longer, so that a flow's steps and its
   * last page are reported within its time (review of #112), and a
   * navigation's or a self-test's within theirs (F273). `null` between
   * requests.
   */
  private waitEndsBy: number | null = null;
  /** When the captures of the flow under way are over, read or not (F625). */
  private capturesEndBy: number | null = null;
  /** The requests whose answers were read to their end (F620). */
  private readonly finished = new WeakSet<DriverRequest>();
  /**
   * The address a failed step of the flow that runs was reported as a
   * timeout of, whether a read of it was refused or its own words follow
   * the timeout: the flow's last page names it, should its request fail
   * before that page is captured, so that the timeout is booked where it
   * was named, wherever the page sent the tab after it (the second to
   * fourth reviews of #112).
   */
  private namedUnanswered: string | null = null;
  /**
   * The responses of the main frame's requests, as the driver reported
   * them: a redirect's hops are described from these, not asked of the
   * driver again, which a tab that waits for its next document may not
   * answer (the second review of #112).
   */
  private readonly hopAnswers = new WeakMap<DriverRequest, DriverResponse>();
  /**
   * The state each XHR and fetch of the request that runs was asked in, and
   * how often that one had begun anew by then. Begun anew with every
   * request: the driver keeps its requests for long, and through them this
   * would keep every page a tab has shown, its data included (the review
   * of #119).
   */
  private askedIn = new WeakMap<DriverRequest, Asker>();
  /** Every XHR and fetch the tab asked for: one that is in no {@link askedIn} any more is an earlier request's. */
  private readonly askedEver = new WeakSet<DriverRequest>();
  /** The state of the page a flow or a click left last, for a file that page turns out to have sent the tab to. */
  private left: DocumentState | null = null;
  /** The requests of the page the tab shows that are neither answered to the end nor failed (F290). */
  private readonly onTheWay = new Set<DriverRequest>();
  /** The requests of the tab that is open, for a wait until its network is idle (F542). */
  private running: RunningRequests;
  /** The page a load came to that sent the tab to a file and stayed, if any since the load began. */
  private stayed: DocumentState | null = null;
  /** The address of a file the browser began to save before the driver named its answer. */
  private savedEarly: string | null = null;
  /** The latest request for a document of the tab: its driver may name no answer to it (F260). */
  private lastAsked: DriverRequest | null = null;
  /** The document Chrome holds back no more though it painted nothing ({@link PageSession.firstPaint}). */
  private unpainted: DriverRequest | null = null;
  /** The driver's id of that file. */
  private savedEarlyId: string | null = null;
  /** The first file saved since the last click began (F225). */
  private savedByClick: { readonly address: string; readonly id: string | null } | null = null;
  /** How many files the browser began to save in this tab. */
  private downloads = 0;
  /** What was asked since the open document's state took over, in order. */
  private askers: Asker[] = [];
  /**
   * The addresses the tab came to show since then, the latest last: a page
   * the browser brings back asks and logs at once, before anything here
   * has seen which page it is (the review of #119).
   */
  private readonly moves = new Map<string, Move>();
  /**
   * The reads under way, each with what cuts it short, and whether it
   * waits for the document of the navigation under way: every read on
   * Chrome, one that holds for it on Firefox (F235).
   */
  private readonly reading = new Map<(error: Error) => void, boolean>();
  /**
   * The reads under way, each with what looks again at when its time is
   * over: a navigation begun meanwhile bounds it anew (the second review
   * of #112).
   */
  private readonly rearming = new Set<() => void>();
  /**
   * The tabs the page of the flow that runs opened (F184): those the
   * persona was put back in front of, and those a step has reported. A
   * visit has them from the first look that sees a consent dialog until the
   * hand's work ends: what the answering click opens is looked at as in a
   * flow (F338). `null` otherwise, where a tab a page opens is closed at
   * once.
   */
  private flowTabs: FlowTabs | null = null;
  /**
   * What a visit with a hand closes the browser's file window with (F443)
   * and the message of a file that broke off (F477), and has as {@link PageSession.flowTabs} once it saw a consent dialog;
   * `null` outside one, and once the window stayed.
   */
  private visitTabs: FlowTabs | null = null;
  /** Whether the open tab is being replaced by a fresh one (F96). */
  private replacing = false;

  constructor(private readonly parts: SessionParts) {
    this.use = { page: parts.driver.page, document: newDocument() };
    this.running = new RunningRequests(parts.driver.page, parts.driver.unreadUntold);
    this.listen(parts.driver.page);
    parts.driver.onOpenedTab(
      heard((pending?: boolean, tab?: DriverTab) => {
        this.tabOpened(pending === true, tab);
      }),
    );
    parts.driver.dialog?.onStill?.(() => {
      (this.flowTabs ?? this.visitTabs)?.closeStill();
    });
  }

  /**
   * A page opened a tab (F184). In a flow the tab is the flow's: the
   * persona is put back in front of the flow's page at once, and the step
   * that runs reports it. Outside a flow no request asked for it, and it is
   * closed at once: nothing a page opens outlives the request it opened in,
   * or reaches another. One the answer to a consent dialog opened is closed
   * once the persona is back from it ({@link PageSession.backToVisit}).
   *
   * @param pending whether its site has not answered yet (F280): a flow
   *   looks at it for a moment and goes back to its page.
   * @param tab the tab, once the browser reports it.
   */
  private tabOpened(pending: boolean, tab?: DriverTab): void {
    if (this.replacing) {
      // The fresh tab's own report, or one that comes while it opens: the
      // request it is for closes what is not its tab once it has one.
      return;
    }
    const tabs = this.flowTabs;
    if (tabs === null) {
      void this.closeOtherTabs();
    } else if (pending) {
      tabs.begun += 1;
      this.lookAtTab(tabs);
    } else {
      // One that is reported as it closes may be the request's before, whose
      // end closed it: the flow's own began to open in it.
      const open = tab !== undefined && this.parts.driver.otherTabs().includes(tab);
      if (tab !== undefined && (open || tabs.told.size < tabs.begun)) {
        tabs.told.add(tab);
      }
      if (open && tabs.told.size > tabs.begun) {
        // Nobody said that it began to open.
        this.lookAtTab(tabs);
      }
      if (tabs.look === null) {
        this.keepFront().catch(() => undefined);
      }
    }
  }

  /**
   * The tabs a page opens from now on, none yet (F184).
   *
   * @param seed the request's seed. The looks at empty tabs have a stream of
   *   their own: the hand's draws are the same whether the page opened such a
   *   tab or not (F280).
   * @param back hears that the persona is back at its page, with that stream.
   * @param lifted as {@link FlowTabs.lifted}.
   */
  private newFlowTabs(
    seed: string,
    back: (random: SeededRandom) => void,
    lifted: () => Promise<unknown>,
  ): FlowTabs {
    let stream: SeededRandom | null = null;
    const random = () =>
      (stream ??= new SeededRandom(this.parts.personaSeed, `${EMPTY_TAB_LABEL}:${seed}`));
    const drawLook = () => {
      this.tempo ??= tempo(this.parts.personaSeed);
      return drawEmptyTabLook(this.tempo, random());
    };
    const tabs: FlowTabs = {
      fronted: new Set(),
      reported: new Set(),
      told: new Set(),
      begun: 0,
      covered: false,
      comings: this.parts.driver.comings?.() ?? 0,
      look: null,
      refused: false,
      looks: 0,
      random,
      drawn: () => stream !== null,
      drawLook,
      back: () => {
        back(random());
      },
      lifted,
      closeByHand: (what) =>
        closeByHand(
          {
            drawLook,
            random,
            hold: () => (this.profile ??= motorProfile(this.parts.personaSeed)).typing.hold,
            device: async () =>
              (this.input ??= new GatedInput(
                await outsideRequest(() => this.parts.driver.openInput()),
              )),
            going: () => {
              this.closes(tabs);
            },
            inFront: () => this.inFront(),
          },
          what,
        ),
      closing: null,
      // The browser tells of it in nobody's name: the hand is the request's.
      closeStill: AsyncResource.bind(() => {
        this.closeStill(tabs);
      }),
      stills: 0,
      messageStays: false,
      openedApp: false,
    };
    return tabs;
  }

  /** The tabs the page opened, where something of theirs is in the way of its hand. */
  private covering(): FlowTabs | null {
    return this.flowTabs !== null && this.inTheWay(this.flowTabs) ? this.flowTabs : null;
  }

  /**
   * Whether the browser's file window is open over the page of a visit that
   * closes it (F443), or a closing by hand still goes on there, a message's
   * too (F390): the hand does nothing beside it.
   */
  private behindDialog(): boolean {
    const { visitTabs: tabs } = this;
    return tabs !== null && (tabs.closing !== null || this.parts.driver.dialog?.open() === true);
  }

  /** Closes every tab of the context besides the open one (F184). */
  private async closeOtherTabs(): Promise<void> {
    const { driver } = this.parts;
    if (driver.closeOtherTabs !== undefined) {
      await driver.closeOtherTabs();
      return;
    }
    await Promise.all(
      driver.otherTabs().map(async (tab) => {
        await driver.closeTab?.(tab);
      }),
    );
  }

  /** What is left of the time of the flow that runs, in ms. A step whose own time is over ends its work before ({@link PageSession.mine}). */
  private flowLeft(): number {
    return Math.max(0, (this.waitEndsBy ?? Date.now()) - Date.now());
  }

  /** Whether the open page has the focus: whether the persona's keys reach it. */
  private focused(): Promise<boolean> {
    // A page that cannot be asked (it is between two documents) is not
    // taken for one that lost the focus. Nor is it asked while the tab waits
    // for the next document: Chrome's answer waits for that document, which
    // may never come (QA round four, flow-01).
    if (this.pending() !== null) {
      return Promise.resolve(true);
    }
    return this.read<boolean>('document.hasFocus()').catch(() => true);
  }

  /**
   * Whether the open page is as far in front as the browser lets it: it has
   * the focus, or a modal dialog keeps it from it and no other window has it
   * ({@link SessionDriver.withheld}): no key goes to another window, nor to
   * one that is on its way ({@link SessionDriver.keys}).
   */
  private async inFront(): Promise<boolean> {
    if ((await this.parts.driver.keys?.()) === false) {
      return false;
    }
    return (await this.focused()) || ((await this.parts.driver.withheld?.()) ?? false);
  }

  /**
   * Whether something a page opened is in front of the open one, or on its
   * way there (F282), as far as anybody asked since. Asks the page nothing.
   */
  private inTheWay(tabs: FlowTabs): boolean {
    return tabs.covered || tabs.comings !== (this.parts.driver.comings?.() ?? 0);
  }

  /**
   * A page of a flow opened a tab, which the browser shows in front of the
   * flow's page: the persona looks at it for a moment and goes back, whether
   * its site has answered (F533) or it is empty still (F280). Tabs that open
   * during that look are part of it, and what one shows meanwhile does not
   * end it.
   */
  private lookAtTab(tabs: FlowTabs): void {
    tabs.covered = true;
    if (tabs.look?.over === false) {
      return;
    }
    tabs.looks += 1;
    if (tabs.looks > EMPTY_TAB_LOOKS) {
      // The persona goes back no more: this one stays in front.
      return;
    }
    let end: () => void = () => undefined;
    const ended = new Promise<void>((resolve) => {
      end = resolve;
    });
    const back = async () => {
      // A tab that opens from now on is one to look at anew.
      look.over = true;
      let refused = false;
      if (this.standsStill()) {
        // The persona is at one of them, for the dialog there.
        await tabs.closing?.catch(() => undefined);
      }
      if (this.flowTabs === tabs) {
        // The page is put in front of all there are.
        for (const tab of this.parts.driver.otherTabs()) {
          tabs.fronted.add(tab);
        }
        // The browser's word for it: the page's own answer below tells
        // nothing here in Chrome, whose pages say that they have the focus
        // whatever is in front of them (the driver has it emulated).
        // Firefox's page has it back once it is in front (ADR 0021), which
        // the waits after this read: a step fails where the browser does
        // not put the page in front in time, and where the page has no
        // focus then.
        refused = await this.refusesFront();
      }
      if (tabs.look === look) {
        tabs.look = null;
        tabs.refused = refused;
      }
      end();
    };
    const timer = setTimeout(() => void back(), tabs.drawLook());
    const look: EmptyTabLook = {
      over: false,
      ended,
      end: () => {
        clearTimeout(timer);
        tabs.look = null;
        end();
      },
    };
    tabs.look = look;
  }

  /**
   * Waits until the persona is back from the tab it looks at, and its page
   * has the focus (F280, F533).
   *
   * @returns as {@link FlowHost.keepFront}.
   * @throws FlowStepError when the page does not get the focus.
   */
  private async backFromTab(tabs: FlowTabs, withinMs: number): Promise<number | null> {
    const began = Date.now();
    const left = () => withinMs - (Date.now() - began);
    const looking = () => tabs.look !== null;
    while (tabs.covered) {
      if (tabs.look !== null) {
        if (left() <= 0) {
          return null;
        }
        const { ended } = tabs.look;
        await (Number.isFinite(withinMs) ? Promise.race([ended, sleep(left())]) : ended);
        this.mine();
        continue;
      }
      if (withinMs === 0) {
        return null;
      }
      // Looked at twice: a page may open the next tab as it gets the focus.
      const stuck = () => tabs.refused || tabs.looks > EMPTY_TAB_LOOKS;
      let seen = 0;
      for (let look = 0; look < FRONT_LOOKS && !stuck() && seen < 2 && !looking(); look += 1) {
        seen = (await this.inFront()) ? seen + 1 : 0;
        if (seen < 2) {
          await sleep(FRONT_REST_MS);
        }
        if (seen === 0 && !stuck() && !looking()) {
          await this.frontAgain(tabs, look, undefined, left());
        }
      }
      this.mine();
      if (looking()) {
        continue;
      }
      const again = tabs.looks > EMPTY_TAB_LOOKS;
      const closed = stuck() || seen < 2 ? !again && (await this.closeMessage(tabs, left())) : true;
      if (closed === null) {
        return null;
      }
      if (!closed) {
        const others = this.parts.driver.otherTabs();
        throw again
          ? new FlowStepError(
              `the page opened a tab in front of itself again each of the ${EMPTY_TAB_LOOKS} times the persona came back to it`,
            )
          : new TabStays(
              `a tab the page opened${others.length === 0 ? ', whose site has not answered,' : ` (${others.map((tab) => tab.url()).join(', ')})`} stays in front of the flow's page`,
            );
      }
      if (looking()) {
        // The page opened the next tab while a message was closed.
        continue;
      }
      tabs.covered = false;
      tabs.looks = 0;
      tabs.back();
    }
    return Date.now() - began;
  }

  /**
   * Keeps the flow's page the one the persona's hand and keys reach
   * (F184). A browser puts a tab a page opened in front of the page; the
   * page is put in front of it again, as a person who goes back to it does,
   * and must then have the focus. A page that lost the focus while no tab
   * was reported yet is given a moment for the report: a driver may report
   * a tab only once its first document came.
   *
   * A tab that is in front still, as one is in Firefox whose site answers
   * late, is gone back from again, as a person clicks their own tab again,
   * for as long as there is time (F533).
   *
   * @param withinMs how long a look at a tab is
   *   waited for (F280), the closing of a window or a message (F292, F390),
   *   and a tab that stays; without it, and in a visit, the page is gone back to once.
   * @returns as {@link FlowHost.keepFront}.
   * @throws FlowStepError when a tab the page opened stays in front of it.
   */
  private async keepFront(withinMs = Number.POSITIVE_INFINITY): Promise<number | null> {
    const began = Date.now();
    let before = 0;
    for (;;) {
      try {
        const waited = await this.broughtFront(withinMs - before);
        return waited === null ? null : before + waited;
      } catch (thrown) {
        const tabs = this.flowTabs;
        // A visit has no step whose time this could take: it goes on behind the tab.
        const step = tabs !== null && tabs !== this.visitTabs && Number.isFinite(withinMs);
        if (!(thrown instanceof TabStays) || !step) {
          throw thrown;
        }
        const rest = tabs.random().uniform(...OWN_TAB_AGAIN_MS);
        if (Date.now() - began + rest + FRONT_LOOKS * FRONT_REST_MS > withinMs) {
          await this.tellFront(tabs);
          throw thrown;
        }
        await sleep(rest);
        this.ofFlow(tabs);
        if (tabs.covered && tabs.look === null) {
          // Chrome's page says that it has the focus whatever is in front of it: the browser's word counts.
          tabs.refused = await this.refusesFront();
          this.ofFlow(tabs);
        }
        before = Date.now() - began;
      }
    }
  }

  /**
   * Writes down what a step that ends as a tab "stays in front" went by
   * (F668): whether the display's keys are the page's window's, and whether
   * the page says that it has the focus and is shown. `null` is no answer.
   */
  private async tellFront(tabs: FlowTabs): Promise<void> {
    const { driver, log } = this.parts;
    const told = <T>(asked: Promise<T> | undefined) =>
      Promise.race([asked?.catch(() => null) ?? null, sleep(TOLD_FRONT_MS).then(() => null)]);
    const [keys, focused, shown] = await Promise.all([
      told(driver.keys?.()),
      told(this.read<boolean>('document.hasFocus()')),
      told(this.read<string>('document.visibilityState')),
    ]);
    log.warn(
      { keys, focused, shown, refused: tabs.refused, tabs: driver.otherTabs().length },
      "a flow's page is not taken for the one in front",
    );
  }

  /** Puts the open tab in front: whether the browser did not say in time that it is. */
  private refusesFront(): Promise<boolean> {
    return Promise.race([
      this.parts.driver.front().then(
        () => false,
        () => true,
      ),
      sleep(FRONT_LOOKS * FRONT_REST_MS).then(() => true),
    ]);
  }

  /** One go of {@link PageSession.keepFront}. */
  private async broughtFront(withinMs: number): Promise<number | null> {
    this.mine();
    const tabs = this.flowTabs;
    if (tabs === null) {
      return 0;
    }
    let waited = 0;
    // For all of the windows that come together.
    const until = Date.now() + FRONT_LIMIT_MS;
    for (let look = 0; look < COMINGS_LOOKS; look += 1) {
      // Nothing puts the page in front of a window that is yet to be shown.
      while (this.parts.driver.coming?.() === true && Date.now() < until) {
        await sleep(FRONT_REST_MS);
        this.ofFlow(tabs);
      }
      // First: behind it the page counts as one in front.
      const closed = await this.closeDialog(tabs, withinMs - waited);
      if (closed === null) {
        return null;
      }
      waited += closed;
      const comings = this.parts.driver.comings?.() ?? 0;
      const others = this.parts.driver.otherTabs();
      if (
        !tabs.covered ||
        (tabs.look === null &&
          tabs.looks <= EMPTY_TAB_LOOKS &&
          others.some((tab) => !tabs.fronted.has(tab)))
      ) {
        const message = await this.behindThePage(tabs, withinMs - waited);
        if (message === null) {
          return null;
        }
        waited += message;
      }
      const back = tabs.covered ? await this.backFromTab(tabs, withinMs - waited) : 0;
      if (back === null) {
        return null;
      }
      waited += back;
      if ((this.parts.driver.comings?.() ?? 0) === comings) {
        tabs.comings = comings;
        return waited;
      }
      // Another window began to open meanwhile.
    }
    throw new FlowStepError(
      `windows opened in front of the flow's page again each of the ${COMINGS_LOOKS} times it was put in front`,
    );
  }

  /**
   * Brings the persona of a visit back from the tabs the answer to a consent
   * dialog opened, as a flow's is brought back, and closes them (F338). A
   * visit has no step to fail: where the page does not come back, or not in
   * time, they are closed all the same and it goes on, and what opens after
   * that is closed at once.
   *
   * @param until when the time of the answer is over.
   */
  private async backToVisit(tabs: FlowTabs, until: number): Promise<void> {
    const { driver, log } = this.parts;
    if (this.flowTabs !== tabs || (!this.inTheWay(tabs) && driver.otherTabs().length === 0)) {
      return;
    }
    let back: number | null = null;
    try {
      const within = Math.max(0, until - Date.now());
      // What waits for a window on its way, or puts the page in front, has
      // bounds of its own, which a flow's step gives it.
      back = await Promise.race([this.keepFront(within), sleep(within).then(() => null)]);
    } catch (thrown) {
      // Work of a request that is over ends here.
      this.mine();
      log.warn(
        { err: thrown },
        'the persona did not come back from a tab or a window the answer to a consent dialog opened: a tab is closed',
      );
      if (driver.dialog?.open() === true) {
        // Closed as often as it is by hand, and there still.
        this.visitTabs = null;
      }
    }
    if (back === null) {
      tabs.look?.end();
      this.flowTabs = null;
    }
    await this.closeOtherTabs();
  }

  /**
   * Closes the file window that the page of a visit opened, as a flow's is
   * closed (F443): a link the hand clicked may open it and lead on, and the
   * window stays over the page that comes. A visit has no step to fail:
   * where the window stays, or its time ends, it goes on behind it, and no
   * more is tried.
   */
  private async closeVisitDialog(): Promise<void> {
    const { visitTabs: tabs, waitEndsBy } = this;
    const { driver, log } = this.parts;
    if (tabs === null || driver.dialog === undefined) {
      return;
    }
    const until = waitEndsBy ?? Date.now();
    let why: unknown = 'the time of the visit ended';
    const closed = await this.closeDialog(tabs, until - Date.now()).catch((thrown: unknown) => {
      // Work of a request that is over ends here.
      this.mine();
      why = thrown;
      return null;
    });
    if (closed === null) {
      log.warn({ err: why }, `${driver.dialog.name} stays in front of the page of a visit`);
      this.visitTabs = null;
    }
  }

  /**
   * Closes the browser's own window in which a file is chosen, as a person
   * does who chooses none: after a look at it, with Escape (F292). While it
   * is open no click and no key reaches the page. The page hears `cancel`
   * and then `focus`, as of a person.
   *
   * @param withinMs how long that is waited for; it goes on after that, and the next step waits for its end.
   * @returns the milliseconds waited; `null` when it was not over.
   * @throws FlowStepError when it stays, or the page opens it again each time.
   */
  private async closeDialog(tabs: FlowTabs, withinMs: number): Promise<number | null> {
    const { dialog } = this.parts.driver;
    // The clock may tick meanwhile: a step that failed would name a window that never was.
    if (dialog === undefined || (tabs.closing === null && !dialog.open())) {
      return 0;
    }
    const began = Date.now();
    let nth = 0;
    while (tabs.closing !== null || dialog.open()) {
      // A message's closing is waited for as this window's own is.
      let { closing } = tabs;
      if (closing === null) {
        if (currentGrant()?.active !== true) {
          // A report of the browser's brought this here, which has no hand: the step closes it.
          return 0;
        }
        if (withinMs <= 0) {
          return null;
        }
        if (nth >= DIALOG_CLOSINGS) {
          throw new FlowStepError(
            `${dialog.name} was closed ${DIALOG_CLOSINGS} times and is still in front of the flow's page`,
          );
        }
        nth += 1;
        closing = this.closing(tabs, () => this.closeDialogByHand(tabs, dialog));
      }
      // One that failed, a step before that began it having ended say, is begun anew.
      if (!(await overWithin(closing, withinMs - (Date.now() - began)))) {
        return null;
      }
      this.closes(tabs);
    }
    return Date.now() - began;
  }

  /**
   * Begins to close a dialog the page stands still behind as it opens
   * (F579): a read or a wait under way ends only once it is gone. What
   * comes next waits for that closing, as for any other. A page that opens
   * one after another has {@link DIALOG_CLOSINGS} of them closed a step.
   */
  private closeStill(tabs: FlowTabs): void {
    const { dialog } = this.parts.driver;
    if (
      dialog?.onStill === undefined ||
      !dialog.open() ||
      tabs.closing !== null ||
      tabs.stills >= DIALOG_CLOSINGS
    ) {
      return;
    }
    tabs.stills += 1;
    // One that opened meanwhile was told of already. Where a closing fails,
    // the next step or act begins it anew and says why.
    this.closing(tabs, () => this.closeDialogByHand(tabs, dialog)).then(
      () => {
        this.closeStill(tabs);
      },
      () => undefined,
    );
  }

  /** Whether the page answers no read as the persona is about to close what it stands still behind (F579). */
  private standsStill(): boolean {
    const { dialog } = this.parts.driver;
    return (
      dialog?.onStill !== undefined && ((this.flowTabs ?? this.visitTabs)?.closing ?? null) !== null
    );
  }

  /** Has the persona close something by hand: called only where {@link FlowTabs.closing} is `null`. */
  private closing<T>(tabs: FlowTabs, close: () => Promise<T>): Promise<T> {
    const closing = close().finally(() => {
      tabs.closing = null;
    });
    tabs.closing = closing;
    return closing;
  }

  private async closeDialogByHand(
    tabs: FlowTabs,
    dialog: NonNullable<SessionDriver['dialog']>,
  ): Promise<void> {
    let closed = false;
    try {
      await dialog.goTo?.();
      closed = await tabs.closeByHand({
        shown: () => Promise.resolve(dialog.open()),
        ready: () => dialog.giveKeys(),
        key: 'Escape',
      });
    } finally {
      if (!closed) {
        await dialog.takeKeys();
      }
      await dialog.comeBack?.();
    }
    if (closed) {
      tabs.back();
    }
  }

  /** What the page says of the input it was given; `null` where it does not say it at once. */
  private async inputSeen(selector: string | null): Promise<InputSeen | null> {
    if (this.awaited() !== null) {
      return null;
    }
    const seen = await Promise.race([
      this.page.evaluate<InputSeen | null>(inputSeenExpression(selector)),
      sleep(INPUT_SEEN_MS).then(() => null),
    ]).catch(() => null);
    return typeof seen?.born === 'number' ? seen : null;
  }

  /**
   * As {@link FlowHost.watchInput}: only in Chrome, and only once a page of
   * the flow, or a frame in it, opened an app's link. No other step asks a
   * page anything for it.
   *
   * @param hand what the hand did so far: a tab with nothing to go back to is sent no key, and a
   *   scroll whose time is over turns no wheel.
   */
  private async watchInput(
    tabs: FlowTabs,
    action: FlowAction,
    hand: () => BehaviorCounts,
  ): Promise<((thrown?: unknown) => Promise<string | null>) | null> {
    if (!tabs.openedApp || this.parts.driver.appLinksUntold === true || !givesInput(action)) {
      return null;
    }
    const selector = 'selector' in action ? (action.selector ?? null) : null;
    const before = await this.inputSeen(selector);
    if (before === null) {
      return null;
    }
    const { keys, notches, clicks } = hand();
    return async (thrown) => {
      if (
        (action.action === 'back' && hand().keys === keys) ||
        (action.action === 'scroll' && (action.human ?? true) && hand().notches === notches)
      ) {
        return null;
      }
      // Once it clicked, what a step misses may be missing for that click: a field without the keys,
      // a list without the option.
      const clicked =
        (action.action === 'type' || action.action === 'select') && hand().clicks !== clicks;
      const failed = clicked ? undefined : thrown;
      const until = Date.now() + INPUT_SEEN_MS;
      for (;;) {
        const after = await this.inputSeen(selector);
        if (after === null || !inputLost(action, before, after, failed)) {
          return null;
        }
        if (Date.now() >= until) {
          return INPUT_LOST;
        }
        await sleep(INPUT_LOOK_MS);
      }
    };
  }

  /**
   * Puts the tabs that were reported behind the flow's page, as {@link PageSession.keepFront} says.
   *
   * @param withinMs how long the closing of a message in front of it is waited for (F390).
   * @returns how long that took, in ms; `null` when it was not over.
   */
  private async behindThePage(tabs: FlowTabs, withinMs: number): Promise<number | null> {
    const { driver } = this.parts;
    let others = driver.otherTabs();
    if (others.every((tab) => tabs.fronted.has(tab)) && (await this.inFront())) {
      if (driver.mayBeBehind?.() !== true) {
        return 0;
      }
      // One of them may have been used again: a page in front already is told nothing by this.
    } else if (others.length === 0) {
      const until = Date.now() + TAB_REPORT_MS;
      while (others.length === 0 && !tabs.covered && Date.now() < until) {
        await sleep(FRONT_REST_MS);
        others = driver.otherTabs();
        // One that was never shown, or closed at once, is behind already.
        if (others.length === 0) {
          const began = Date.now();
          if (await this.inFront()) {
            return 0;
          }
          const closed = await this.closeMessage(tabs, withinMs);
          if (closed !== false) {
            return closed === null ? null : this.backFromMessage(tabs, began);
          }
        }
      }
      // With none, the page lost the focus to a window that is no page's or
      // that nobody told of, such as the dialog a colour is chosen in: the
      // persona goes back to its page, as a click on it does for a person
      // (F282).
      if (others.length === 0 && (tabs.covered || (await this.inFront()))) {
        return 0;
      }
    }
    if (tabs.look !== null) {
      // One came meanwhile: the persona goes back once it has looked at it.
      return 0;
    }
    const from = Date.now();
    if (await this.takenBack(tabs, withinMs)) {
      for (const tab of others) {
        tabs.fronted.add(tab);
      }
      tabs.refused = false;
      tabs.looks = 0;
      return this.backFromMessage(tabs, from);
    }
    for (const tab of others) {
      tabs.fronted.add(tab);
    }
    this.ofFlow(tabs);
    // A browser that never answers ends the step as one that refuses does.
    const until = Date.now() + FRONT_LIMIT_MS;
    const answered = await Promise.race([
      driver.front().then(() => true),
      sleep(FRONT_LIMIT_MS).then(() => false),
    ]);
    tabs.refused = false;
    tabs.looks = 0;
    // One look at least where the browser answered, however late.
    for (let look = 0; answered && look < FRONT_LOOKS; look += 1) {
      if (look > 0 && Date.now() >= until) {
        break;
      }
      this.ofFlow(tabs);
      if (await this.inFront()) {
        return 0;
      }
      await sleep(FRONT_REST_MS);
      await this.frontAgain(tabs, look, until);
    }
    const began = Date.now();
    const closed = await this.closeMessage(tabs, withinMs);
    if (closed !== false) {
      return closed === null ? null : this.backFromMessage(tabs, began);
    }
    throw others.length === 0
      ? new FlowStepError("a window of the browser's stays in front of the flow's page")
      : new TabStays(
          `a tab the page opened (${others.map((tab) => tab.url()).join(', ')}) stays in front of the flow's page`,
        );
  }

  /** The persona is back at its page from a message it closed: the ms since then. */
  private backFromMessage(tabs: FlowTabs, began: number): number {
    tabs.back();
    return Date.now() - began;
  }

  /**
   * Closes the message Firefox shows in front of the page where a file that
   * a flow's page saves broke off (F390). It has the keys where the page has
   * not, and a file stands still. The page is put in front once more right
   * before the key: what else had the keys, a tab or the address bar, has
   * them no more then, and nothing is pressed. The key is Escape, which
   * accepts nothing in whatever else may be there. A window to choose a file
   * in is none, and is closed first ({@link PageSession.closeDialog}).
   *
   * @param withinMs how long that is waited for; it goes on after that, and the next step waits for its end.
   * @returns whether there was one and the page is in front; `null` when the closing was not over.
   */
  private async closeMessage(tabs: FlowTabs, withinMs: number): Promise<boolean | null> {
    const { driver } = this.parts;
    const shown = async () =>
      !tabs.messageStays && driver.downloads?.still === true && (await this.messageShown());
    if (!(await shown())) {
      return false;
    }
    const stays = async () => {
      await Promise.race([
        driver.front().catch(() => undefined),
        sleep(FRONT_LOOKS * FRONT_REST_MS),
      ]);
      // The page gets the focus a moment after it is in front.
      for (let look = 0; look < MESSAGE_LOOKS; look += 1) {
        await sleep(FRONT_REST_MS);
        if (!(await shown())) {
          return false;
        }
      }
      // A visit may have given it up during the last look.
      return !tabs.messageStays;
    };
    // One that goes on, of a file window too, is waited for: no second key.
    let { closing } = tabs;
    if (closing === null) {
      if (currentGrant()?.active !== true) {
        // As in closeDialog: a report of the browser's has no hand.
        return false;
      }
      if (withinMs <= 0) {
        return null;
      }
      closing = this.closing(tabs, () => tabs.closeByHand({ shown, ready: stays, key: 'Escape' }));
    }
    if (!(await overWithin(closing, withinMs))) {
      return null;
    }
    this.closes(tabs);
    return (await closing.catch(() => false)) === true || (await this.inFront());
  }

  /** Whether a message of the browser's own is in front of the page, and no window to choose a file in. */
  private async messageShown(): Promise<boolean> {
    const { driver } = this.parts;
    return (await driver.covered?.()) === true && driver.dialog?.open() !== true;
  }

  /**
   * As {@link Cover.cleared}: a button pressed while the message is there is
   * the message's, though it may not be known yet that the file broke off.
   *
   * @param withinMs how long its closing may take.
   * @throws FlowStepError when it stays, or its closing was not over.
   */
  private async messageCleared(
    tabs: FlowTabs,
    withinMs = Number.POSITIVE_INFINITY,
  ): Promise<boolean> {
    const ends = Date.now() + withinMs;
    const until = Math.min(ends, Date.now() + FRONT_LIMIT_MS);
    let there = false;
    // Without a file under way there is none, and the browser is not asked.
    while ((this.parts.driver.downloads?.size ?? 0) > 0 && (await this.messageShown())) {
      there = true;
      const closed = await this.closeMessage(tabs, ends - Date.now());
      if (closed === true) {
        break;
      }
      // It may have gone as its closing was given up.
      if (closed === null || (Date.now() >= until && (await this.messageShown()))) {
        throw new FlowStepError("a message of the browser's stays in front of the flow's page");
      }
      await sleep(FRONT_REST_MS);
      this.closes(tabs);
    }
    return there;
  }

  /**
   * Sees, right before the button goes down in a flow, that the press is
   * for its page: a message of the browser's own is closed, and the page is
   * put in front of a tab it may have used again since the step began (F531).
   *
   * @returns as {@link PageSession.messageCleared}.
   */
  private async pressable(): Promise<boolean> {
    const tabs = this.flowTabs;
    if (tabs === null) {
      return false;
    }
    const cleared = await this.messageCleared(tabs);
    const { driver } = this.parts;
    if (driver.otherTabs().length > 0 || driver.mayBeBehind?.() === true) {
      await this.keepFront(this.flowLeft());
    }
    return cleared;
  }

  /**
   * As {@link PageSession.messageCleared} for the hand of a visit, which has
   * no step to fail: where the message stays, or the visit's time ends, it
   * goes on behind it, as it does behind a file window that stays (F476).
   */
  private async visitMessageCleared(): Promise<boolean> {
    const tabs = this.flowTabs ?? this.visitTabs;
    if (tabs === null || tabs.messageStays) {
      return false;
    }
    try {
      return await this.messageCleared(tabs, (this.waitEndsBy ?? Date.now()) - Date.now());
    } catch (thrown) {
      if (!(thrown instanceof FlowStepError)) {
        throw thrown;
      }
      this.parts.log.warn(
        { err: thrown },
        "a message of the browser's stays in front of the page of a visit",
      );
      tabs.messageStays = true;
      return false;
    }
  }

  /**
   * Closes what the browser shows of its own over the page of a visit: the
   * window to choose a file in (F443), then the message of a file that broke
   * off (F477).
   *
   * @returns whether there was such a message, and it is gone.
   */
  private async clearVisit(): Promise<boolean> {
    await this.closeVisitDialog();
    const tabs = this.flowTabs ?? this.visitTabs;
    if (!(await this.visitMessageCleared())) {
      return false;
    }
    tabs?.back();
    return true;
  }

  /**
   * Has a flow's page the keys that print it: a step that only reads left a
   * window to choose a file in or a message in front of it, and the print
   * may be a step's of that kind, or the final page's (F292, F390). Where
   * one stays the driver says why it does not print.
   */
  private async keysToPrint(): Promise<void> {
    const tabs = this.flowTabs;
    if (tabs === null) {
      return;
    }
    try {
      if ((await this.closeDialog(tabs, FRONT_LIMIT_MS)) !== null) {
        await this.messageCleared(tabs);
      }
    } catch (thrown) {
      if (!(thrown instanceof FlowStepError)) {
        throw thrown;
      }
    }
  }

  /**
   * Throws where the flow the tabs are of has the tab no more: a go that a
   * report of the browser began runs on when that flow ends, and the open
   * tab is then another request's (F282). Such a go is no step's work, so
   * {@link PageSession.mine} alone does not tell.
   */
  private ofFlow(tabs: FlowTabs): void {
    this.mine();
    if (this.flowTabs !== tabs) {
      throw new TabGivenUp('the flow whose page this put in front is over');
    }
  }

  /** As {@link PageSession.ofFlow}, for what closes the file window or a message: a visit closes them before any consent dialog too (F443, F477). */
  private closes(tabs: FlowTabs): void {
    if (this.visitTabs === tabs) {
      this.mine();
    } else {
      this.ofFlow(tabs);
    }
  }

  /**
   * Puts the flow's page in front once more where it still has not the focus
   * (F282). In Firefox a window that opens is shown first and its page takes
   * the focus a moment later: a persona back before that loses it again,
   * and no wait brings it back. {@link FRONT_AGAIN} times a go at most, each
   * bounded in time, and only where the page just said that it has not the
   * focus. Chrome's page always says that it has it.
   *
   * @param look which look at the focus this follows, from 0.
   * @param until when the go is over.
   * @param withinMs how long the step has for a moment at another window (F668).
   */
  private async frontAgain(
    tabs: FlowTabs,
    look: number,
    until = Number.POSITIVE_INFINITY,
    withinMs = Number.POSITIVE_INFINITY,
  ): Promise<void> {
    const nth = (look + 1) / FRONT_AGAIN_LOOKS;
    if (!Number.isInteger(nth) || nth > FRONT_AGAIN) {
      return;
    }
    const within = Math.min(FRONT_LOOKS * FRONT_REST_MS, until - Date.now());
    if (within <= 0) {
      return;
    }
    this.ofFlow(tabs);
    if (await this.takenBack(tabs, Math.min(until - Date.now(), withinMs))) {
      return;
    }
    await Promise.race([this.parts.driver.front().catch(() => undefined), sleep(within)]);
  }

  /**
   * Gets the flow's page the focus back that a tab behind it took as it
   * loaded (F668). Its tab is in front already, so going back to it gives it
   * nothing: the persona goes to another window for a moment and back. Only
   * a step does that, whose hand lets go of its keys before it asks for the
   * page: a report of the browser's may come while one is down.
   *
   * @returns whether the page has the focus again.
   */
  private async takenBack(tabs: FlowTabs, withinMs: number): Promise<boolean> {
    const { driver } = this.parts;
    const until = Date.now() + withinMs;
    if (
      driver.leave === undefined ||
      currentGrant()?.active !== true ||
      (await driver.robbed?.()) !== true
    ) {
      return false;
    }
    const away = tabs.random().uniform(...WINDOW_AWAY_MS);
    if (Date.now() + away + FRONT_LOOKS * FRONT_REST_MS > until) {
      return false;
    }
    this.ofFlow(tabs);
    await driver.leave(away);
    for (let look = 0; look < FRONT_LOOKS; look += 1) {
      this.ofFlow(tabs);
      if (await this.inFront()) {
        return true;
      }
      await sleep(FRONT_REST_MS);
    }
    return false;
  }

  /**
   * The addresses of the tabs the flow's page opened that no step has
   * reported yet (F184). One too long to name is told of in words: the tab
   * was opened all the same (F293), and so was one that closed itself since (F553).
   */
  private openedTabs(): string[] {
    const tabs = this.flowTabs;
    if (tabs === null) {
      return [];
    }
    // One that closed before its first document came has no address to name.
    const fresh = [...new Set([...tabs.told, ...this.parts.driver.otherTabs()])].filter(
      (tab) => !tabs.reported.has(tab) && tab.url() !== '',
    );
    for (const tab of fresh) {
      tabs.reported.add(tab);
    }
    return fresh.slice(0, OPENED_TABS_LIMIT).map((tab) => nameable(tab.url()));
  }

  /**
   * The use of the tab by a request that is over, when the work running
   * now is of one (F252): step work a flow gave up on, which went on after
   * the flow returned and another request was given the tab. `null` for
   * the work of the request the tab is given to, and for what the browser
   * reports.
   */
  private stale(): TabUse | null {
    const use = working.getStore()?.use ?? null;
    if (use !== null && use !== this.use) {
      return use;
    }
    // A step whose grant was revoked, its flow having given up on it, is
    // over too, though its request goes on (the review of #116): it reads
    // nothing more, and a document state it would put in place is dropped
    // (the setter below). It still holds the request's own state object:
    // what notes in that, or acts in the tab, after a wait asks
    // {@link PageSession.mine} first.
    if (currentGrant()?.active === false) {
      return use ?? this.use;
    }
    return null;
  }

  /**
   * The open tab; for work of a request that is over, the tab that request
   * was given, which is closed once it was replaced (F252): such work never
   * reaches the tab of the request after it.
   */
  private get page(): DriverPage {
    return this.stale()?.page ?? this.parts.driver.page;
  }

  /** The key the persona holds for the browser's shortcuts. */
  private get shortcutKey(): ShortcutKey {
    return this.parts.driver.shortcutKey ?? 'Control';
  }

  /**
   * The state of the document the request is on; for work of a request
   * that is over, the one that request left (F252): what such work still
   * notes changes nothing of the request after it. A request that goes on
   * in the tab the one before it left shares that state object until its
   * own first navigation replaces it.
   */
  private get document(): DocumentState {
    return (this.stale() ?? this.use).document;
  }

  private set document(state: DocumentState) {
    const stale = this.stale();
    if (stale !== null && stale === this.use) {
      // A step whose grant was revoked, while its flow's final capture or
      // its request still runs: the document state it would put in place
      // is dropped (the review of #116).
      return;
    }
    if (stale === null) {
      this.logTo(state);
    }
    (stale ?? this.use).document = state;
  }

  /**
   * Counts what the context logs from now on, or from `at`, with the given
   * document, not with the one the tab was on.
   */
  private logTo(state: DocumentState, at = this.parts.driver.console.mark()): void {
    const open = this.use.document.console.at(-1);
    if (open !== undefined) {
      open.to = Math.min(open.to, at);
    }
    state.console.push({ from: at, to: Number.POSITIVE_INFINITY });
    this.askers = [];
    this.wanted = new Map();
    this.moves.clear();
  }

  /**
   * Makes the state of the page `address` was loaded from the open one,
   * with what that page asked for and logged since the tab shows it: since
   * the tab came to its address, the last change of it where the page goes
   * by another, or since the state left took over, where the tab never
   * moved to that one's page (the review of #119).
   */
  private handOver(adopted: DocumentState, address: string): void {
    const left = this.document;
    const moved = new Set<RecordedXhr>();
    const since = this.moves.get(addressKey(address)) ??
      [...this.moves.values()].at(-1) ?? {
        log: left.console.at(-1)?.from ?? this.parts.driver.console.mark(),
        asked: 0,
        scripts: 0,
      };
    for (const asker of this.askers.slice(since.asked)) {
      if (asker.state !== left || asker.turn !== left.turn) {
        continue;
      }
      asker.state = adopted;
      asker.turn = adopted.turn;
      for (const { xhr, body } of asker.records) {
        moved.add(xhr);
        adopted.xhr.push(xhr);
        adopted.bodies.push(body);
      }
    }
    left.xhr = left.xhr.filter((record) => !moved.has(record));
    adopted.bytes = Number.POSITIVE_INFINITY;
    for (const script of [...left.scriptUrls].slice(since.scripts)) {
      left.scriptUrls.delete(script);
      adopted.scriptUrls.add(script);
    }
    this.logTo(adopted, since.log);
    this.use.document = adopted;
  }

  /**
   * Refuses work of a step or request that is over before it asks the
   * driver for anything of the open tab (F252): it is the work's that goes
   * on, the same request's or another's.
   *
   * @throws TabGivenUp for such work.
   */
  private mine(): void {
    if (this.stale() !== null) {
      throw new TabGivenUp(
        'the step or request this work belonged to is over: nothing is asked of the tab',
      );
    }
  }

  /**
   * Listens to the page that is open: what loads in it fills the state of
   * the document. Done again for every fresh tab; a listener of a tab that
   * was replaced ignores what may still come from it.
   */
  private listen(page: DriverPage): void {
    const live = () => this.parts.driver.page === page;
    page.on(
      'request',
      heard((asked: DriverRequest) => {
        if (!live()) {
          return;
        }
        this.onTheWay.add(asked);
        const kind = asked.resourceType();
        if (kind === 'script') {
          if (this.document.scriptUrls.size < SCRIPTS_LIMIT) {
            this.document.scriptUrls.add(signalAddress(asked.url()));
          }
        } else if (kind === 'xhr' || kind === 'fetch') {
          // A redirect's next hop is the same page's request.
          const before = asked.redirectedFrom();
          const asker = before === null ? undefined : this.askedIn.get(before);
          const { document } = this;
          this.askedEver.add(asked);
          if (asker !== undefined) {
            this.askedIn.set(asked, asker);
          } else if (before === null || !this.askedEver.has(before)) {
            const asks: Asker = {
              state: document,
              turn: document.turn,
              records: [],
              wanted: this.wanted,
            };
            this.askedIn.set(asked, asks);
            this.askers.push(asks);
          }
        }
        try {
          if (asked.isNavigationRequest() && asked.frame() === this.page.mainFrame()) {
            // A redirect's next hop goes on with the wait of its chain: the
            // hops of one navigation are one wait (review of #112).
            const before = asked.redirectedFrom();
            const document = this.askedForDocument(asked.url());
            if (document !== null) {
              this.documentOf.set(asked, document);
            }
            const over = this.lateHop(asked);
            if (over !== null) {
              this.ledFrom.set(asked, over.request);
              this.toldLast.add(over.request);
              if (!this.wasLeft(asked) && (!over.awaited || over.asked !== this.documentsAsked)) {
                // Another navigation took that load's place since.
                return;
              }
            }
            this.ofThePage(asked, () => {
              this.documentsAsked += 1;
              this.document.sentTo = asked.url();
              this.lastAsked = asked;
            });
            if (over !== null) {
              // The load is over: the tab waits for nothing of it.
              return;
            }
            const sending = this.sending;
            const carried = sending !== null && before !== null && before === sending.request;
            if (!carried && this.wasLeft(asked)) {
              // Told late: the tab waits for it no more.
              return;
            }
            this.sending = carried
              ? { ...sending, request: asked, redirected: false }
              : {
                  request: asked,
                  chain: asked,
                  since: Date.now(),
                  from: this.document.response,
                  redirected: false,
                };
            this.loadFailed = false;
            this.failure = null;
            this.answerDue = null;
            this.silent = null;
            if (!carried) {
              // Firefox asks again, in a request of its own, once its proxy
              // wanted the credentials (a `407`, which is no answer of the
              // page; measured on Camoufox 156): the load's all the same.
              const { loadAsked: load, loadFrom, response } = this.document;
              const typed = typeof load === 'object' && response === loadFrom ? load.url() : load;
              if (typeof typed === 'string' && plainAddress(asked.url()) === plainAddress(typed)) {
                this.document.loadAsked = asked;
                this.document.loadFrom = response;
              }
              if (this.idle) {
                void this.seeToIdle(this.sending);
              }
              // The reads under way wait for this navigation's document now.
              for (const rearm of [...this.rearming]) {
                rearm();
              }
            }
          }
        } catch {
          // A request without a frame (a service worker's) is no navigation of the page.
        }
      }),
    );
    page.on(
      'response',
      heard((response: DriverResponse) => {
        if (live()) {
          this.onResponse(response);
        }
      }),
    );
    page.on(
      'requestfailed',
      heard((failed: DriverRequest) => {
        if (live()) {
          const answer = this.hopAnswers.get(failed);
          if (this.answerDue?.request === failed && answer !== undefined && isAttachment(answer)) {
            this.fileRefused(answer);
          }
          if (
            this.answerDue?.request === failed &&
            // Firefox stays on the page it shows where it let go of the answer
            // itself, and where an error names a file. After any other
            // failure its own page comes, also for an error that is a file by
            // its type alone, or that broke off behind its head (F729).
            (BROKEN_OFF.test(failed.failure()?.errorText ?? '') ||
              (answer !== undefined && isAttachment(answer)))
          ) {
            this.answerDue = null;
          }
          this.received(failed);
          if (this.flowTabs !== null && opensApp(failed)) {
            this.flowTabs.openedApp = true;
          }
          if (this.asksDocument(failed)) {
            this.document.openedApp ||= !/^https?:/i.test(failed.url());
            const cut = CUT_SHORT.exec(failed.failure()?.errorText ?? '');
            if (cut !== null) {
              this.cutShort = { request: failed, name: cut[1] ?? cut[2] ?? null };
            }
            if (this.leaving?.chain === this.beganWith(failed)) {
              // Its page comes no more, where the tab does not show it yet.
              // After a failure that is no breaking off the browser shows its
              // own page, Firefox under that address (F734).
              const name = failed.failure()?.errorText ?? '';
              const broken = BROKEN_OFF.test(name);
              this.leaving.answered = !broken;
              // Firefox stays on its page for an app's link, and for an error that names a file.
              const stays =
                MAY_KEEP_PAGE.test(name) ||
                (this.parts.driver.readsWaitForCommit !== true &&
                  answer !== undefined &&
                  isAttachment(answer));
              this.leaving.failed = !broken && !stays && this.leaving.shown === null;
            }
            this.failedLoads = [
              ...this.failedLoads.slice(1 - FAILED_LOADS_KEPT),
              {
                request: failed,
                awaited: this.sending?.request === failed,
                asked: this.documentsAsked,
              },
            ];
          }
        }
        // The document the tab waited for will not come (flow-01).
        if (live() && (this.sending?.request ?? this.silent) === failed) {
          this.sending = null;
          const name = failed.failure()?.errorText ?? '';
          if (!BROKEN_OFF.test(name)) {
            this.loadFailed = true;
            this.failure = failureOf(name);
            if (MAY_KEEP_PAGE.test(name)) {
              this.wentToApp(failed);
            }
            if (this.idle) {
              // Its request is over, and so is any stop it was given: the
              // page Chrome shows for it now would ask for it again (F261).
              void this.stopLoad(true);
            }
          }
        }
      }),
    );
    page.on(
      'requestfinished',
      heard((finished: DriverRequest) => {
        this.finished.add(finished);
        // Its answer was read to the end, whether or not a response was
        // reported for it: the tab waits for it no more (review of #112).
        // A redirect's hop is reported finished too, before its next hop is
        // asked: the chain goes on (the second review of #112).
        if (live()) {
          this.received(finished);
        }
        if (live() && this.sending?.request === finished && !this.sending.redirected) {
          this.sending = null;
        }
      }),
    );
    page.on(
      'download',
      heard((download: DriverDownload) => {
        if (live()) {
          this.downloads += 1;
          const address = withoutFragment(download.url());
          const id = downloadId(download);
          this.savedByClick ??= { address, id };
          this.saves(address);
          // Which file answered is told by the driver's id: another may have
          // been saved from the same address (F225).
          if (this.document.file === address) {
            this.document.fileId ??= id;
          } else if (this.savedEarly === address) {
            this.savedEarlyId ??= id;
          }
          // The answer to the navigation is a file the browser saves: no
          // document comes (flow-01). Another download (a link's, a frame's)
          // says nothing of it (review of #112).
          if (this.sending !== null && download.url() === this.sending.request.url()) {
            this.sending = null;
          }
        }
      }),
    );
    page.on(
      'framenavigated',
      heard((frame: DriverFrame) => {
        if (live() && frame === page.mainFrame()) {
          const address = withoutFragment(page.url());
          const { leaving } = this;
          if (
            leaving?.answered === true &&
            (address === withoutFragment(leaving.to) || isBrowserErrorPage(address))
          ) {
            leaving.shown = address;
          }
          const { document } = this;
          this.arrived(address);
          if (document.response !== null && withoutFragment(document.response.url()) === address) {
            // The page is there: what was shown before it does not come back.
            document.settled ??= this.documentsAsked;
            document.before = null;
          }
          const key = addressKey(address);
          if ([...this.moves.keys()].at(-1) === key) {
            // The same page still: a fragment, or the address given again.
            return;
          }
          // What is asked from here on may turn out to be another page's.
          this.wanted = new Map();
          this.moves.delete(key);
          this.moves.set(key, {
            log: this.parts.driver.console.mark(),
            asked: this.askers.length,
            scripts: this.document.scriptUrls.size,
          });
          if (this.moves.size > SHOWN_LIMIT) {
            this.moves.delete(this.moves.keys().next().value ?? key);
          }
        }
      }),
    );
    // Until a document came with the state, these are of the page before,
    // whose load may end late (the review of #119).
    page.on(
      'domcontentloaded',
      heard(() => {
        if (live() && this.document.held) {
          this.document.domContentLoaded ??= Date.now() - this.document.started;
        }
      }),
    );
    page.on(
      'load',
      heard(() => {
        if (live() && this.document.held) {
          this.document.load ??= Date.now() - this.document.started;
        }
      }),
    );
    // A renderer that crashed answers nothing again: what waits for it is
    // cut now (F103).
    page.on(
      'crash',
      heard(() => {
        if (live()) {
          this.stopAnswering({
            code: 'navigation_failed',
            message: RENDERER_CRASHED,
          });
        }
      }),
    );
    // Nor does a tab that is gone, by itself or with its browser: what was
    // not read of it is missing, not empty.
    page.on(
      'close',
      heard(() => {
        if (live()) {
          this.stopAnswering({
            code: 'aborted',
            message: TAB_CLOSED,
          });
          this.gone = this.whatWent();
          for (const end of [...this.resting]) {
            end();
          }
        }
      }),
    );
  }

  /**
   * Notes a file the browser began to save from `address`. Only one the
   * tab itself was sent to says something of the page it shows: a frame's,
   * a link's or a script's other download leaves the load going on (the
   * review of #119). Where the page shown sent the tab to the file, the
   * tab still shows it, and the state is that page's again; the address
   * stays named as where the tab was sent.
   */
  private saves(address: string): void {
    this.arrived(address);
    this.answeredDocument(address);
    const state = this.document;
    if (state.settled === this.documentsAsked) {
      // The tab was sent nowhere since it shows the page: a frame's file,
      // or Chrome's second word on one the page stayed for.
      return;
    }
    const answered = state.response === null ? null : withoutFragment(state.response.url());
    // Chrome's debugger may name a file before the driver names its answer: a
    // page the tab came to is not the file of its own address.
    if (answered === address && state.settled === null) {
      if (state.before === null) {
        state.file = address;
        if (this.left !== null) {
          // A flow's page that is still loading goes on with it.
          this.stays(this.left, address);
        }
      } else {
        this.stays(state, address);
        this.shownAgain(state, state.before);
      }
    } else if (state.sentTo !== null && withoutFragment(state.sentTo) === address) {
      // Its answer was not named, or is not yet: Chrome's debugger may tell
      // of the file first.
      if (state.held) {
        if (this.savedEarly !== address) {
          this.savedEarlyId = null;
        }
        this.savedEarly = address;
      } else {
        state.file = address;
      }
    }
  }

  /** Gives a state back what it said of the page the tab still shows, before the answer to where that page sent it. */
  private shownAgain(state: DocumentState, before: ShownBefore): void {
    const { turn } = state;
    state.before = null;
    if (turn === before.turn) {
      state.response = before.response;
      state.shownBy = before.shownBy;
      return;
    }
    // A redirect came between, at whose end the state began anew: what
    // came since is the page's as well. Its stretch of the log never
    // ended.
    for (const asker of this.askers) {
      if (asker.state === state && asker.turn === turn) {
        asker.turn = before.turn;
      }
    }
    Object.assign(state, before, {
      xhr: [...before.xhr, ...state.xhr],
      bodies: [...before.bodies, ...state.bodies],
      scriptUrls: new Set([...before.scriptUrls, ...state.scriptUrls]),
      domContentLoaded: before.domContentLoaded ?? state.domContentLoaded,
      load: before.load ?? state.load,
      bytes: Number.POSITIVE_INFINITY,
    });
  }

  /**
   * Notes that a redirect the tab was answered with led to an app: the tab
   * shows the page that sent it there, and the state is that page's again,
   * in a load that is not over yet too (F689, F690). A typed address that
   * leads there has no such page, and stays the hop it is.
   */
  private wentToApp(hop: DriverRequest): void {
    const { response } = this.document;
    if (response?.request() === hop && leadsToApp(response)) {
      this.keepsPage(hop);
    }
  }

  /**
   * As {@link PageSession.wentToApp} where only Chrome's debugger saw the
   * redirect to the app, behind others its driver told of: looked for
   * whenever the state is asked, as the two tell of it in no order.
   */
  private wentToAppUntold(): void {
    const state = this.document;
    const { response } = state;
    if (response !== null && isFollowed(response) && this.leftByRedirect(state.sentTo)) {
      state.before = shownBefore(state);
      this.keepsPage(response.request());
      this.document.openedApp = true;
    }
  }

  /**
   * Notes that a flow's tab was led to an error answer that names a file:
   * Firefox stays on the page it shows, and the flow is on that answer all
   * the same (F735), as on Chrome, which shows a page of its own there. A
   * `goto` sees to its own ({@link unsavedFile}).
   */
  private fileRefused(answer: DriverResponse): void {
    const state = this.document;
    if (
      this.parts.driver.readsWaitForCommit === true ||
      answer.status() < 400 ||
      state.response !== answer ||
      state.loadAsked !== undefined ||
      this.freshOnNavigation !== 'always'
    ) {
      return;
    }
    const at = withoutFragment(answer.url());
    state.brokenOff = {
      error: refusedFile(answer),
      url: at,
      at,
      head: null,
      response: answer,
      unanswered: [],
      shownAt: withoutFragment(this.page.url()),
    };
  }

  /** Gives the state back to the page whose tab ended at the redirect `hop`. */
  private keepsPage(hop: DriverRequest): void {
    const { before } = this.document;
    if (before !== null) {
      this.shownAgain(this.document, before);
    } else {
      // A flow gave the hop a state of its own; an entry's link does too,
      // whose page is not the one asked for.
      const { left } = this;
      const from = left === null ? null : loadedFrom(left);
      if (this.freshOnNavigation !== 'always' || left === null || from === null) {
        return;
      }
      this.handOver(left, from);
    }
    const state = this.document;
    state.settled = this.documentsAsked;
    state.sentTo = null;
    state.appByRedirect = true;
    for (let asked: DriverRequest | null = hop; asked !== null; asked = asked.redirectedFrom()) {
      this.received(asked);
    }
  }

  /**
   * Notes that a request gets nothing more: its document is there to its
   * end, and shown a moment later (10 ms, measured on Firefox 156), or
   * never comes, broken off by a stop, a file or another navigation (F261).
   */
  private received(asked: DriverRequest): void {
    this.onTheWay.delete(asked);
    if (this.unshown?.request === asked) {
      this.unshown = null;
    }
  }

  /** Notes that the tab shows the document of `address`, or saves it as a file (F261). */
  private arrived(address: string): void {
    if (withoutFragment(this.answerDue?.request.url() ?? '') === address) {
      this.answerDue = null;
    }
    if (withoutFragment(this.unshown?.request.url() ?? '') === address) {
      this.unshown = null;
    }
  }

  /** The navigation whose document the tab waits for, answered or not (F261). */
  private awaited(): Sending | null {
    return this.sending ?? this.unshown;
  }

  /** Notes that the tab still shows the page of `state`, which sent it to the file at `address`. */
  private stays(state: DocumentState, address: string): void {
    state.savedAt = address;
    state.settled = this.documentsAsked;
    this.stayed = state;
  }

  /**
   * A load that failed other than by its time: the browser broke it off (a
   * `304` it kept no page for, an answer with no content) or shows its own
   * page, and the tab waits for no document of it (QA round four, flow-01).
   * One that ran out of time goes on loading. A navigation that is not the
   * load's own, which the page before began meanwhile, is waited for as
   * ever (the third review of #112).
   *
   * @param state the document's state the load began in.
   */
  private loadEnded(error: NavigationError, state: DocumentState): void {
    const own = state.loadAsked === undefined || this.sending?.chain === state.loadAsked;
    // A load of a request that is over says nothing of the open tab (F252).
    if (this.stale() !== null) {
      return;
    }
    if (error.code === 'timeout') {
      const awaited = this.awaited();
      if (awaited?.chain === state.loadAsked) {
        this.overdue = awaited?.chain ?? null;
      }
      return;
    }
    if (own) {
      this.sending = null;
    }
    if (this.sending === null && error.net_error !== null && !BROKEN_OFF.test(error.message)) {
      // The driver may say so before it reports the request as failed.
      this.loadFailed = true;
      this.failure = failureOf(error.message);
    }
  }

  /** Marks the open page as one that answers no read, and cuts every read under way. */
  private stopAnswering(why: Unanswering): void {
    this.unanswering ??= why;
    for (const cut of [...this.reading.keys()]) {
      cut(new PageUnanswering(this.unanswering.message));
    }
  }

  /**
   * Waits `ms` on the page, and no longer once its tab closed, by itself or
   * with its browser: such a wait may take minutes, and a sidecar that is
   * told to stop has seconds to answer it (F624).
   *
   * @returns whether the tab was there to the end.
   */
  private async rest(ms: number): Promise<boolean> {
    if (this.gone === null) {
      await new Promise<void>((resolve) => {
        const end = () => {
          clearTimeout(timer);
          this.resting.delete(end);
          resolve();
        };
        const timer = setTimeout(end, Math.max(0, ms));
        this.resting.add(end);
      });
    }
    return this.gone === null;
  }

  /**
   * What took the open tab away, asked as it closes (F336), in the words a
   * flow reports and Kage reads.
   */
  private async whatWent(): Promise<string> {
    const { driver } = this.parts;
    await sleep(BROWSER_END_MS);
    return driver.browserEnded
      ? BROWSER_ENDED
      : 'tab_closed: the tab closed before the flow was done';
  }

  /**
   * Why the open tab is there no more; `null` while it is, its renderer
   * crashed or not. A browser that ended as the tab opened closed it before
   * anybody listened to it.
   */
  private async tabGone(): Promise<string | null> {
    if (this.unanswering === null) {
      return this.parts.driver.browserEnded ? BROWSER_ENDED : null;
    }
    return this.unanswering.message === TAB_CLOSED ? this.gone : null;
  }

  /** The last page of a flow, which says why its tab was gone before it was read (F336). */
  private async withTabGone(result: PageResult): Promise<PageResult> {
    if (result.error?.message !== TAB_CLOSED) {
      return result;
    }
    const message = (await this.tabGone()) ?? TAB_CLOSED;
    return { ...result, error: { ...result.error, message } };
  }

  /**
   * The navigation the tab waits for, where a read of the tab waits for its
   * document ({@link SessionDriver.readsWaitForCommit}, Chrome); `null` on an
   * engine whose reads the document before answers, and while the tab
   * waits for no document (QA round four, flow-01).
   */
  private pending(): Sending | null {
    return this.waitsFor(false);
  }

  /**
   * The navigation a read waits for the document of: on an engine whose
   * reads wait for it (Chrome) any read's, on one whose reads the page
   * before answers (Firefox) only one that holds for it (F235); `null`
   * while the tab waits for no document. On Firefox the hold ends when the
   * address answers: Firefox may show the page before a while longer,
   * until enough of the body came, and a read then is of that page (F278).
   *
   * @param hold whether the read holds for it: it reads the page for a result.
   */
  private waitsFor(hold: boolean): Sending | null {
    return this.parts.driver.readsWaitForCommit === true || hold ? this.sending : null;
  }

  /**
   * Holds a flow step that waits for the page, on Firefox, for the document
   * the tab waits for, as Chrome's waits do (F235): as long as the step has,
   * whatever the read limit says of that document (F687).
   *
   * @param deadline when the step's time is over.
   * @param what what the step waits for, for its words.
   * @throws a step's own failure where its time ends first, and why the page
   *   is not read where it answers no read any more.
   */
  private async heldFor(deadline: number, what: string): Promise<void> {
    const sending = this.waitsFor(true);
    if (!(await this.holdForDocument(deadline))) {
      throw new FlowStepError(
        `${what} did not come within the step's time: the tab still waited for ${sending?.request.url() ?? 'its next page'}`,
      );
    }
    const refused = this.refusal(true);
    if (refused !== null) {
      throw refused;
    }
  }

  /**
   * Whether the tab shows the browser's own error page in place of the page
   * it was sent to, by the page itself: its navigation failed, or was
   * answered with an error and an empty body (F189). A failure alone does
   * not say so: Firefox keeps the page a link to an app was followed from
   * ({@link PageSession.settleFailure}, F300). The look at the document
   * asks nothing of the site.
   */
  private async showsErrorPage(): Promise<boolean> {
    return (await this.lookForErrorPage()) === true;
  }

  /** The look of {@link PageSession.showsErrorPage}; `null` where the page did not answer it. */
  private async lookForErrorPage(): Promise<boolean | null> {
    const page = this.page;
    if (isBrowserErrorPage(page.url())) {
      return true;
    }
    if (this.sending !== null || (this.failure === null && !this.mayShowErrorPage())) {
      return false;
    }
    const looked = page.evaluate<string>(READ_DOCUMENT_URI);
    const uri = await Promise.race([looked, sleep(ERROR_PAGE_LOOK_MS * 5)]).catch(() => null);
    return typeof uri === 'string' ? isBrowserErrorPage(uri) : null;
  }

  /**
   * Whether a navigation failed, or was answered with a page the tab does
   * not show yet, and it is not known which one the tab goes on with (F300,
   * F726, F727).
   */
  private unsettled(): boolean {
    return (this.failure !== null && !this.failure.shown) || this.pageDue();
  }

  /** Whether the tab is about to go from the page it shows to one that was answered, or to Firefox's page in its place. */
  private pageDue(): boolean {
    return (
      // Chrome's reads wait for either by themselves.
      this.parts.driver.readsWaitForCommit !== true &&
      this.answerDue !== null &&
      Date.now() < this.answerDue.until
    );
  }

  /**
   * Waits, after a navigation failed, until the tab shows the browser's own
   * error page, or that page is due no more: the tab then keeps the page it
   * shows, and the failure is forgotten (F300). In between, the page before
   * still answers, though it may be about to go. A page that does not
   * answer the look is not seen to stay: it is asked for a while longer.
   *
   * @returns `false` when `until` came first.
   */
  private async settleFailure(until = Number.POSITIVE_INFINITY): Promise<boolean> {
    for (;;) {
      const { failure } = this;
      if (!this.unsettled() || this.stale() !== null || this.unanswering !== null) {
        return true;
      }
      if (failure === null || failure.shown) {
        if (Date.now() >= (this.waitEndsBy ?? Number.POSITIVE_INFINITY)) {
          return true;
        }
        if (Date.now() >= until) {
          return false;
        }
        await sleep(HOLD_LOOK_MS);
        continue;
      }
      const shows = await this.lookForErrorPage();
      if (shows === true) {
        failure.shown = true;
        return true;
      }
      const now = Date.now();
      if (now >= failure.settles + (shows === null ? ERROR_PAGE_DUE_MS : 0)) {
        // Another navigation may have begun, and failed, during the look.
        if (this.failure === failure) {
          this.failure = null;
        }
        continue;
      }
      if (now >= (this.waitEndsBy ?? Number.POSITIVE_INFINITY)) {
        return true;
      }
      if (now >= until) {
        return false;
      }
      await sleep(HOLD_LOOK_MS);
    }
  }

  /**
   * Fails a flow step at once where the tab shows the browser's own error
   * page (F273): nothing the step waits for comes there.
   *
   * @throws `navigation_failed` naming the address the browser could not load.
   */
  private async failIfErrorPage(): Promise<void> {
    this.failIfHalfPage();
    if (await this.showsErrorPage()) {
      // Chrome's page is at an address of Chrome's own (F582).
      const { sentTo } = this.document;
      throw new Error(`navigation_failed: ${this.shownErrorPage(sentTo ?? this.page.url())}`);
    }
  }

  /**
   * Looks every moment until `deadline` whether the tab shows the browser's
   * own error page, as {@link PageSession.failIfErrorPage}.
   *
   * @returns `at`, which fails once it does and never settles otherwise,
   *   and `stop`, which ends the looks.
   */
  private failsOnErrorPage(deadline: number): { at: Promise<never>; stop: () => void } {
    // Read anew at every look: `stop` ends them while one is under way.
    const looks = { stopped: false };
    const at = (async (): Promise<never> => {
      while (!looks.stopped && Date.now() < deadline) {
        await this.failIfErrorPage();
        await sleep(ERROR_PAGE_LOOK_MS);
      }
      return new Promise<never>(() => undefined);
    })();
    at.catch(() => undefined);
    return {
      at,
      stop: () => {
        looks.stopped = true;
      },
    };
  }

  /**
   * Waits until the page has an element. Firefox's driver first waits for
   * the navigation the tab is on, and never hears that one ended which the
   * site redirected to an app (`mailto:`): the page is asked itself then
   * ({@link PageSession.silent}). So it is where that driver's own parser
   * does not know a selector the browser takes (`*|a`, `div[title`; F701).
   */
  private async attached(selector: string, timeout: number): Promise<void> {
    const until = Date.now() + timeout;
    const looks = { over: false, own: false };
    const byDriver = this.page
      .waitForSelector(selector, { state: 'attached', timeout })
      .catch((thrown: unknown) => {
        if (!isUnknownToDriver(thrown)) {
          throw thrown;
        }
        looks.own = true;
        return new Promise<never>(() => undefined);
      });
    const byPage = (async () => {
      while (!looks.over && Date.now() < until) {
        if (
          (looks.own || this.silent !== null) &&
          (await this.read<boolean>(existsExpression(selector)).catch(() => false))
        ) {
          return;
        }
        await sleep(SILENT_LOOK_MS);
      }
      if (looks.own) {
        const late = new Error(
          `Timeout ${timeout}ms exceeded while waiting for the selector ${selector}`,
        );
        late.name = 'TimeoutError';
        throw late;
      }
      // The driver's own words end the wait.
      await byDriver;
    })();
    byPage.catch(() => undefined);
    try {
      await Promise.race([byDriver, byPage]);
    } finally {
      looks.over = true;
      byDriver.catch(() => undefined);
    }
  }

  /**
   * What the driver tells of an answer only once its whole body is there
   * (Camoufox's body, F276), waited for until `until` and a
   * moment more ({@link WHOLE_GRACE_MS}). A body that stalls is no page
   * that stopped answering: nothing is marked for it.
   *
   * @param until when the capture waits for the whole no more: see
   *   {@link PageSession.wholeEnd}.
   * @param hold as {@link PageSession.waitsFor}.
   * @returns what the driver told, or `null` where it did not in that time.
   */
  private async wholeBy<T>(ask: () => Promise<T>, until: number, hold: boolean): Promise<T | null> {
    const refused = this.refusal(hold);
    if (refused !== null) {
      throw refused;
    }
    const wait = Math.max(WHOLE_GRACE_MS, until - Date.now());
    const told = ask();
    told.catch(() => undefined);
    let timer: NodeJS.Timeout | undefined;
    const over = new Promise<null>((resolve) => {
      timer = setTimeout(() => {
        resolve(null);
      }, wait);
    });
    try {
      return await Promise.race([told, over]);
    } finally {
      clearTimeout(timer);
    }
  }

  /**
   * The protocol of an answer, where the driver tells it by now. Firefox's
   * knows it only once the answer has ended, and no capture waits for it
   * alone: of a page that goes on loading it is `null` (F620).
   *
   * @param ended whether the answer is known to have ended.
   * @param hold as {@link PageSession.waitsFor}.
   */
  private async toldProtocol(
    response: DriverResponse,
    ended: boolean,
    hold: boolean,
  ): Promise<string | null> {
    if (this.refusal(hold) !== null) {
      return null;
    }
    const told = this.parts.driver.protocolOf(response).catch(() => null);
    // One that has ended is told in a moment.
    const moment = ended || this.finished.has(response.request()) ? WHOLE_GRACE_MS : 0;
    return Promise.race([told, sleep(moment).then(() => null)]);
  }

  /**
   * Until when a capture waits for what the driver tells of an answer only
   * once its whole body is there (F276): the request's own time, `until`,
   * and never more than the read limit from now. One end for all of the
   * capture's such waits, so that a stalled body costs it one.
   */
  private wholeEnd(until: number): number {
    const limit = this.parts.readLimitMs ?? READ_LIMIT_MS;
    return Date.now() + Math.min(limit, Math.max(0, until - Date.now()));
  }

  /**
   * Bounds what a read waits for the tab's next document by `until`, the
   * request's own time (F273): a page that sends the tab on again and again
   * keeps no read past it. The reads under way look at their time again.
   */
  private boundReads(until: number): void {
    this.waitEndsBy = until;
    for (const rearm of [...this.rearming]) {
      rearm();
    }
  }

  /**
   * Waits, on an engine whose reads the page before answers (Firefox), while
   * the tab waits for the document of a navigation under way, as a read of
   * Chrome's does: until that document came or the navigation ended
   * otherwise. A step that waits for the page gives `until`, the end of its
   * own time, and waits so long (F687). Without it the document's time ends
   * the wait ({@link PageSession.waitEnds}), and the reads that hold for it
   * fail from then on as a timeout of its address, as Chrome's do (F235).
   * Where the navigation failed, on either engine, it goes on until the tab
   * shows which page it is on ({@link PageSession.settleFailure}). Asks the
   * site nothing.
   *
   * @returns whether the tab waits for no document any more, or its wait
   *   was given up; `false` when `until` came first.
   */
  private async holdForDocument(until?: number): Promise<boolean> {
    const native = this.parts.driver.readsWaitForCommit === true;
    const waits = () =>
      native || this.stale() !== null || this.waitingOn(true) !== null ? null : this.waitsFor(true);
    for (;;) {
      const sending = waits();
      if (sending === null) {
        if (!(await this.settleFailure(until))) {
          return false;
        }
        if (waits() === null) {
          return true;
        }
        continue;
      }
      const left = (until ?? this.waitEnds(sending)) - Date.now();
      if (left <= 0) {
        if (until !== undefined) {
          return false;
        }
        this.stopWaiting(sending);
        return true;
      }
      await sleep(Math.min(HOLD_LOOK_MS, left));
    }
  }

  /**
   * Until when a read waits for the document of `pending`: the read limit
   * counted from when its navigation was asked, the hops of its redirects
   * included, and never past the end of the flow that runs (review of #112).
   */
  private waitEnds(pending: Sending): number {
    return Math.min(this.timeOver(pending), this.waitEndsBy ?? Number.POSITIVE_INFINITY);
  }

  /**
   * When the document of `pending` is out of time: the read limit counted
   * from when its navigation was asked, whatever reads wait for it (the
   * second review of #112). A flow's end bounds the reads, not this.
   */
  private timeOver(pending: Sending): number {
    return pending.since + (this.parts.readLimitMs ?? READ_LIMIT_MS);
  }

  /**
   * Marks the page as one that answers no read until the navigation the
   * tab waits for ends, its document not having come in time, and cuts
   * every read under way: they all wait for the same document (flow-01).
   */
  private stopWaiting(pending: Sending): Unanswering {
    const age = Math.max(0, Math.round(Date.now() - pending.since));
    const why: Unanswering = {
      code: 'timeout',
      message: `the page the tab was sent to (${pending.request.url()}) did not answer within ${String(age)} ms of being asked: the page cannot be read while the tab waits for it`,
    };
    this.waitedFor = { chain: pending.chain, address: pending.request.url(), why };
    for (const [cut, waits] of [...this.reading]) {
      if (waits) {
        cut(new PageUnanswering(`${why.code}: ${why.message}`));
      }
    }
    return why;
  }

  /**
   * Why the page answers no read while the tab waits for its next document
   * ({@link PageSession.waitedFor}); `null` once that navigation ended, or
   * while its document's time is not over (flow-01). On Firefox only for a
   * read that holds for that document: the page before answers every other
   * (F235).
   */
  private waitingOn(hold = false): Unanswering | null {
    const waited = this.waitedFor;
    if (waited === null) {
      return null;
    }
    if (waited.chain === this.sending?.chain) {
      return this.waitsFor(hold) === null ? null : waited.why;
    }
    this.waitedFor = null;
    return null;
  }

  /**
   * Why the open page is read no further: it stopped answering (F103), or
   * the tab waits for a next document that did not come in time (flow-01);
   * `null` for a page that answers.
   *
   * @param hold as {@link PageSession.waitsFor}.
   */
  private unreadable(hold = false): Unanswering | null {
    return this.unanswering ?? this.waitingOn(hold);
  }

  /**
   * Why the page the tab shows is none: its answer broke off after its head
   * came. Chrome shows what came of it and never fires its `load`; Firefox
   * shows it as if it were whole. Half a page is no answer, as half a body
   * is none at level 1 (F516). `null` for every other page.
   */
  private halfPage(): (Unanswering & NavigationError) | null {
    const { response, file } = this.document;
    const { cutShort } = this;
    if (
      cutShort === null ||
      response?.request() !== cutShort.request ||
      file !== null ||
      isFollowed(response) ||
      noContentStatus(response) !== null ||
      // Chrome's name for a file it does not save (F704).
      (isClientError(response) && cutShort.name === 'ERR_INVALID_RESPONSE')
    ) {
      return null;
    }
    return {
      code: 'navigation_failed',
      // Kage tells by these words such a page from an empty error answer
      // (`BROKE_OFF` in kage-scheduler's `verdicts.rs`; F621).
      message: 'the page broke off before it was whole',
      net_error: cutShort.name,
    };
  }

  /**
   * Fails what waits for a page of which only a part came, or in whose place
   * an error answer came that is a file (F735).
   *
   * @throws `navigation_failed` where the tab shows such a one.
   */
  private failIfHalfPage(): void {
    const half = this.halfPage();
    if (half !== null) {
      throw new FlowStepError(`${half.code}: ${half.message}`);
    }
    const { brokenOff } = this.document;
    if (brokenOff?.error.code === 'navigation_failed') {
      throw new FlowStepError(
        `navigation_failed: the browser could not load ${brokenOff.at}: it answered ${brokenOff.response?.status() ?? 'an error'} with a file, which the browser does not save`,
      );
    }
  }

  /**
   * Why a read of the open page is not asked at all: the page answers no
   * read (F103), or the tab waits for a document whose time is over, which
   * the read would only wait for (flow-01). `null` when it may be asked.
   *
   * @param hold as {@link PageSession.waitsFor}.
   */
  private refusal(hold = false): PageUnanswering | TabGivenUp | null {
    // Work of a request that is over asks nothing of the tab, waits for no
    // answer, and marks nothing of the request after it (F252).
    if (this.stale() !== null) {
      return new TabGivenUp(
        'the step or request this read belonged to is over: the read is not asked',
      );
    }
    if (this.unanswering !== null) {
      return new PageUnanswering(this.unanswering.message);
    }
    const pending = this.waitsFor(hold);
    if (pending !== null && this.waitingOn(hold) === null && Date.now() >= this.waitEnds(pending)) {
      this.stopWaiting(pending);
    }
    const waiting = this.waitingOn(hold);
    return waiting === null ? null : new PageUnanswering(`${waiting.code}: ${waiting.message}`);
  }

  /**
   * A read of the open page, bounded (F103): it fails at once when the page
   * answers no read any more, and when it takes longer than the read limit
   * the page counts as one that does not answer. What the page never
   * answers is left behind; it settles, or not, when the tab is closed.
   *
   * A read that outlasts the limit while the tab waits for a new document
   * is no stuck renderer (QA round four, flow-01): Chrome answers no read
   * of a tab between two documents until the next one comes. That document
   * did not come within the limit, a timeout of the address the tab was
   * sent to: the reads under way are cut, and every read fails at once until
   * that navigation ends, worded as a timeout so that a step that met it
   * reports it as one. The page is not given up for it.
   *
   * Firefox answers such a read from the page before at once (flow-01). A
   * read that holds for the document (`hold`: it reads the page for a
   * result) is asked there only once the tab waits for no document any
   * more, and fails as Chrome's does where that document's time ran out
   * first (F235).
   *
   * @param hold as {@link PageSession.waitsFor}.
   */
  private answer<T>(ask: () => Promise<T>, reads = 1, hold = false): Promise<T> {
    // A refused read sends the browser nothing (the second review of #112).
    const refused = this.refusal(hold);
    if (refused !== null) {
      return Promise.reject(refused);
    }
    const native = this.parts.driver.readsWaitForCommit === true;
    const limit = (this.parts.readLimitMs ?? READ_LIMIT_MS) * reads;
    let began = Date.now();
    // Whether the read is over: answered, failed or cut.
    let over = false;
    // Whether the page was asked: a read that holds is asked only later.
    let asking = false;
    // A read waits the read limit; one while the tab waits for its next
    // document, until that document's time is over. Which one holds is
    // looked at again when the time is up: the navigation may have ended,
    // or begun, meanwhile.
    const ends = () => {
      const pending = this.waitsFor(hold);
      const at = pending === null ? began + limit : this.waitEnds(pending);
      return { pending, at: Math.min(at, this.capturesEndBy ?? at) };
    };
    return new Promise<T>((resolve, reject) => {
      let timer: NodeJS.Timeout | undefined;
      const rearm = () => {
        clearTimeout(timer);
        timer = setTimeout(expire, Math.max(0, ends().at - Date.now()));
      };
      const done = () => {
        over = true;
        clearTimeout(timer);
        this.reading.delete(cut);
        this.rearming.delete(rearm);
      };
      const cut = (error: Error) => {
        done();
        reject(error);
      };
      const expire = () => {
        const { pending, at } = ends();
        if (at > Date.now()) {
          timer = setTimeout(expire, at - Date.now());
          return;
        }
        if (this.capturesEndBy !== null && Date.now() >= this.capturesEndBy) {
          this.stopAnswering(CAPTURES_OVER);
          return;
        }
        if (pending !== null) {
          this.stopWaiting(pending);
          return;
        }
        if (!asking || this.standsStill()) {
          // Held, and not asked yet, or behind a dialog that is being
          // closed: the page has had no read to answer.
          began = Date.now();
          rearm();
          return;
        }
        this.stopAnswering({
          code: 'timeout',
          message: `the page did not answer a read within ${String(limit)} ms: ${this.parts.driver.dialog?.open() === true ? `${this.parts.driver.dialog.name} is open over it` : 'its renderer is stuck'}`,
        });
      };
      timer = setTimeout(expire, Math.max(0, ends().at - began));
      this.reading.set(cut, native || hold);
      this.rearming.add(rearm);
      const committed = async () => {
        do {
          while (this.waitsFor(true) !== null && !over) {
            await sleep(HOLD_LOOK_MS);
          }
          if (!over) {
            await this.settleFailure();
          }
        } while (this.waitsFor(true) !== null && !over);
      };
      const asked = (): Promise<T> => {
        asking = true;
        try {
          return ask();
        } catch (error) {
          return Promise.reject(error instanceof Error ? error : new Error(String(error)));
        }
      };
      const work =
        native || !hold || (this.waitsFor(true) === null && !this.unsettled())
          ? asked()
          : committed().then(() => {
              if (over) {
                throw new PageUnanswering('the read was cut before it was asked');
              }
              // Refused now, it sends the browser nothing: its step may be
              // over, or the page may answer no read any more (F252, F103).
              const refused = this.refusal(hold);
              if (refused !== null) {
                throw refused;
              }
              // The read is asked now: its own limit counts from here.
              began = Date.now();
              rearm();
              return asked();
            });
      work.catch(() => undefined);
      work.then(
        (value) => {
          done();
          resolve(value);
        },
        (error: unknown) => {
          done();
          reject(error instanceof Error ? error : new Error(String(error)));
        },
      );
    });
  }

  /**
   * Gives a request the tab it runs in (F96; spec §10.5, §16.5): the open
   * tab when the request names the tab it was last used under (a crawl's
   * next page, which clicks on the page the crawl left there), a fresh one
   * otherwise, which holds nothing of what came before: no page, no
   * history, no session storage. Cookies and local storage are the
   * profile's and stay (D6). The tab a context began with is fresh until
   * its first request.
   *
   * @param name the tab the request names; `null` for one that names none, as every flow and self-test.
   */
  private async tabFor(name: string | null): Promise<void> {
    // What the request before it had opened is no longer looked at.
    this.flowTabs = null;
    this.visitTabs = null;
    await this.takeBack();
    // A page that answers no read is given up, whoever named its tab (F103).
    // So is one whose tab waits for a document, in time or not: the next
    // request must not meet that navigation (review of #112), nor a stop of
    // it that comes late (F261).
    const replace =
      this.tabUsed &&
      (name === null ||
        name !== this.tab ||
        this.tabSpent ||
        this.unreadable() !== null ||
        this.pending() !== null);
    // Work of the request before is over from now on, while the tab is
    // swapped too: the driver points at the fresh tab before the old one is
    // closed, which may take long (the review of #116).
    // Until the fresh tab is there the driver's tab is the old one, and what
    // it still reports is its own request's: the document stays the old one
    // (the review of #116).
    this.use = { page: this.use.page, document: this.use.document };
    if (replace) {
      this.replacing = true;
      try {
        await this.parts.driver.freshPage();
      } finally {
        this.replacing = false;
      }
      // A read of the tab that was replaced ends now: its limit must not
      // mark the fresh one as a page that does not answer (F103).
      for (const cut of [...this.reading.keys()]) {
        cut(new PageUnanswering('the tab was replaced'));
      }
      this.unanswering = null;
      this.gone = null;
      this.sending = null;
      this.unshown = null;
      this.answerDue = null;
      this.waitedFor = null;
      this.loadFailed = false;
      this.failure = null;
      this.silent = null;
      this.tabSpent = false;
      this.running = new RunningRequests(this.page, this.parts.driver.unreadUntold);
      this.listen(this.page);
      this.shown.clear();
      this.documentsAsked = 0;
      this.leaving = null;
      this.failedLoads = [];
      this.onTheWay.clear();
    }
    // The request's own use of the tab: work of a request before it that
    // still runs (a step its flow gave up on) keeps its own, and reads and
    // acts on nothing of this one's (F252).
    const document = replace ? newDocument() : this.use.document;
    this.logTo(document);
    this.askedIn = new WeakMap();
    this.left = null;
    this.stayed = null;
    this.savedEarly = null;
    this.use = { page: this.parts.driver.page, document };
    const request = working.getStore();
    if (request !== undefined) {
      request.use = this.use;
    }
    // A tab a page opened is closed by the request it opened in; one the
    // browser reported only after that is closed here, before anything of
    // this request runs (F184).
    await this.closeOtherTabs();
    this.tab = name;
    this.tabUsed = true;
    this.waitEndsBy = null;
    this.namedUnanswered = null;
    this.forgetDocuments();
  }

  /** Starts the list of the documents the tab asks for anew. */
  private forgetDocuments(): void {
    this.entering = false;
    this.documentsSince = [];
    this.documentsCut = false;
    this.readingFrom = null;
    this.readingCut = false;
  }

  /**
   * Notes a document the main frame asked for, or the one it shows; `null`
   * for none the list names: what is no web address. A link to an app (`tel:`, `whatsapp:`) is announced as a
   * document by Chrome, which hands it on or drops it: nobody was asked. The
   * latest document always has its place, since the page is read from it: it
   * takes that of the one before where the list is full, and an address
   * longer than a result may name gives way to the next one. Either marks
   * the list as cut. While the page is read none gives way before as many
   * more came: {@link namedDocuments} chooses.
   */
  private askedForDocument(address: string): AskedDocument | null {
    const asked = addressKey(withoutFragment(address));
    if (!/^https?:\/\//i.test(address)) {
      return null;
    }
    const list = this.documentsSince;
    const latest = list.at(-1);
    if (latest?.url === asked) {
      return latest;
    }
    const crowded =
      this.readingFrom === null
        ? isOverlong(latest?.url ?? '') || list.length >= MAX_PAGE_DOCUMENTS
        : list.length >= this.readingFrom + MAX_PAGE_DOCUMENTS;
    if (crowded) {
      this.readingCut ||= this.readingFrom !== null;
      list.pop();
      this.documentsCut = true;
      const before = list.at(-1);
      if (before?.url === asked) {
        return before;
      }
    }
    const document = { url: asked, answered: false };
    list.push(document);
    return document;
  }

  /** Notes that the document last asked for at `address` was answered. */
  private answeredDocument(address: string): void {
    const key = addressKey(address);
    const document = this.documentsSince.filter((one) => one.url === key).at(-1);
    if (document !== undefined) {
      document.answered = true;
    }
  }

  /** Notes the document the page shows by the browser's own record: it was answered, whoever asked. */
  private showsDocument(from: string | null): void {
    if (from === null) {
      this.documentsCut = true;
      return;
    }
    const document = this.askedForDocument(from);
    if (document !== null) {
      document.answered = true;
    }
  }

  /**
   * The documents as a result names them, whose address is `finalUrl`: at
   * most as many as a result may, and those the tab asked for since the
   * page was read before any other. Where these alone are more, any of them
   * may be the one that was read: the first ones and the last are named, and
   * between them words Kage reads as no address and refuses. One
   * of these may have an address longer than the result may name, and so
   * may `unanswered`, the one no answer came from: `final_url` names it, or
   * such words do.
   */
  private namedDocuments(
    finalUrl: string,
    unanswered: string | null,
  ): Pick<
    PageResult,
    'documents' | 'documents_truncated' | 'documents_unanswered' | 'unanswered_url'
  > {
    const from = this.readingFrom ?? Math.max(0, this.documentsSince.length - 1);
    this.readingFrom = null;
    const before = this.documentsSince.slice(0, from);
    let read = this.documentsSince.slice(from);
    if (this.readingCut) {
      read = [
        ...read.slice(0, MAX_PAGE_DOCUMENTS - 2),
        { url: UNLISTED_DOCUMENTS, answered: true },
        ...read.slice(-1),
      ];
      this.readingCut = false;
    }
    const list = [...before.slice(0, MAX_PAGE_DOCUMENTS - read.length), ...read];
    let cut = this.documentsCut || list.length < this.documentsSince.length;
    this.documentsSince = list;
    this.documentsCut = cut;
    const named: AskedDocument[] = [];
    const final = addressKey(withoutFragment(finalUrl));
    for (const document of list) {
      const { url, answered } = document;
      const overlong = isOverlong(url);
      cut ||= overlong;
      if (overlong && final === url) {
        continue;
      }
      const last = named.at(-1);
      if (last?.url === url) {
        // What stood between the two is left out.
        last.answered ||= answered;
      } else {
        named.push({ url: overlong ? OVERLONG_ADDRESS : url, answered });
      }
    }
    // A fragment is never sent: an address too long only with it is named.
    const silent =
      unanswered !== null && unanswered.length > MAX_URL_LENGTH
        ? withoutFragment(unanswered)
        : unanswered;
    const unnamed = silent !== null && silent.length > MAX_URL_LENGTH;
    if (unnamed) {
      cut = true;
      // The tab may have gone elsewhere since, and the list holds it no more.
      if (
        withoutFragment(finalUrl) !== silent &&
        !named.some((document) => document.url === OVERLONG_ADDRESS)
      ) {
        const last = named.splice(-1);
        named.splice(MAX_PAGE_DOCUMENTS - 2);
        named.push({ url: OVERLONG_ADDRESS, answered: false }, ...last);
      }
    }
    return {
      documents: named.map((document) => document.url),
      documents_truncated: cut,
      documents_unanswered: named.flatMap((document, at) => (document.answered ? [] : [at])),
      unanswered_url: unnamed ? null : silent,
    };
  }

  /** Whether a request is one for a document of the tab: a service worker's has no frame. */
  private asksDocument(asked: DriverRequest): boolean {
    try {
      return asked.isNavigationRequest() && asked.frame() === this.page.mainFrame();
    } catch {
      return false;
    }
  }

  /** The request a navigation began with: a redirect's hop leads back to it. */
  private beganWith(asked: DriverRequest): DriverRequest {
    let first = asked;
    for (;;) {
      const before = first.redirectedFrom() ?? this.ledFrom.get(first);
      if (before === undefined) {
        return first;
      }
      first = before;
    }
  }

  /**
   * The load that was over before the driver told this request of it, which
   * it names no redirect for ({@link SessionDriver.gaveUpAt}); `null` for a
   * navigation of its own.
   */
  private lateHop(asked: DriverRequest): FailedLoad | null {
    const last = this.parts.driver.gaveUpAt?.() ?? null;
    if (
      last === null ||
      asked.redirectedFrom() !== null ||
      withoutFragment(asked.url()) !== withoutFragment(last.to)
    ) {
      return null;
    }
    const hops = (request: DriverRequest): number => {
      const before = request.redirectedFrom();
      return before === null ? 0 : 1 + hops(before);
    };
    return (
      this.failedLoads.findLast(
        ({ request }) =>
          withoutFragment(request.url()) === withoutFragment(last.from) &&
          // The driver told of all but the last hop.
          hops(request) === last.hops - 1 &&
          !this.toldLast.has(request),
      ) ?? null
    );
  }

  /** Whether a way back leaves, or left, the navigation `asked` is of (F351). */
  private wasLeft(asked: DriverRequest): boolean {
    const chain = this.beganWith(asked);
    return this.leaving?.chain === chain || this.leftBehind.has(chain);
  }

  /**
   * Notes what a document's request or its answer says of the page, unless
   * a way back leaves that navigation: then it is kept until the tab went
   * back or did not, and forgotten once it did (F351, F353). The documents a
   * result lists name it either way: the site was asked for it.
   */
  private ofThePage(asked: DriverRequest, note: () => void): void {
    if (!this.wasLeft(asked)) {
      note();
    } else if (this.leaving?.chain === this.beganWith(asked)) {
      this.leaving.to = asked.url();
      this.leaving.told.push(note);
    }
  }

  /** Makes the answer to a navigation of the main frame the page's. */
  private documentAnswered(asked: DriverRequest, response: DriverResponse): void {
    if (
      this.freshOnNavigation !== 'never' &&
      asked.redirectedFrom() === null &&
      // A `goto` answered with no page is a document left too, though
      // Chrome names no response for its `304` (review of #106).
      (loadedFrom(this.document) !== null || this.document.brokenOff !== null)
    ) {
      // A new document after a click: what was collected belongs to the page that was left.
      const left = this.sentOnFrom(this.document);
      this.leave(this.document);
      this.left = this.document;
      this.document = newDocument();
      this.document.sentFrom = left;
      // Chrome may show its own error page in place of this very answer (an
      // error with nothing in it): where the tab was sent is then all that
      // names it, as after a typed address (F582).
      this.document.sentTo = asked.url();
      if (this.freshOnNavigation === 'once') {
        this.freshOnNavigation = 'never';
      }
    } else {
      if (!isFollowed(response) || leadsToApp(response)) {
        // A file leaves the tab on the page it shows, with all that page
        // has (the review of #119), and so does a redirect to an app (F689).
        this.document.before = shownBefore(this.document);
      }
      if (holdsNoDocument(this.document)) {
        // What came to the page since the navigation began, or since a
        // `goto` was answered with no page, is the page the tab still shows,
        // which no check of this document's capture sees: it goes, and so
        // does what a `goto` answered with no page left behind, where a
        // navigation of the page before takes its state over (review of
        // #106).
        this.document.turn += 1;
        this.document.xhr.length = 0;
        this.document.bodies.length = 0;
        this.document.scriptUrls.clear();
        this.document.console.length = 0;
        this.document.domContentLoaded = null;
        this.document.load = null;
        this.logTo(this.document);
      }
    }
    // The latest one counts: after a challenge resolved itself, the
    // document behind it is the result.
    this.document.response = response;
    this.document.settled = null;
    this.document.brokenOff = null;
    const brings = !isFollowed(response) && noContentStatus(response) === null;
    if (brings) {
      this.document.held = true;
      this.document.shownBy = response;
      this.document.openedApp = false;
      this.document.appByRedirect = false;
      this.document.restsSince = null;
      const reads = this.onTheWay.has(asked);
      this.onTheWay.clear();
      if (reads) {
        this.onTheWay.add(asked);
      }
    }
    if (this.savedEarly === withoutFragment(response.url())) {
      this.savedEarly = null;
      this.saves(withoutFragment(response.url()));
      this.document.fileId ??= this.savedEarlyId;
    }
    this.document.ttfb ??= Date.now() - this.document.started;
    // A redirect sends the tab on, though no request may follow it: one
    // to an address the browser refuses to ask for (a `file:` URL).
    if (isFollowed(response)) {
      this.document.sentTo = redirectTarget(response) ?? this.document.sentTo;
    }
  }

  private onResponse(response: DriverResponse): void {
    const asked = response.request();
    const navigation = this.asksDocument(asked);
    if (navigation && response.status() === 407) {
      // The proxy asking for credentials is no document: the browser
      // answers it and asks again, or the navigation fails.
      this.document.proxyChallenged = true;
      return;
    }
    if (navigation) {
      this.hopAnswers.set(asked, response);
      const document = this.documentOf.get(asked);
      if (document !== undefined) {
        document.answered = true;
      }
      const plain = plainAddress(response.url());
      if (plain !== null) {
        const address = addressKey(plain);
        // Said again, an address moves to the end: the latest stay.
        this.shown.delete(address);
        this.shown.add(address);
        if (this.shown.size > SHOWN_LIMIT) {
          this.shown.delete(this.shown.values().next().value ?? address);
        }
      }
      const followed = isFollowed(response);
      const brings = !followed && noContentStatus(response) === null;
      const waited = this.sending?.request === asked;
      if (waited || !this.wasLeft(asked)) {
        this.unshown = brings && waited ? this.sending : null;
        this.answerDue =
          this.unshown !== null ? { request: asked, until: Date.now() + ERROR_PAGE_DUE_MS } : null;
      }
      this.ofThePage(asked, () => {
        this.documentAnswered(asked, response);
      });
      if (brings && this.leaving?.chain === this.beganWith(asked)) {
        this.leaving.answered = true;
      }
      if (this.sending?.request === asked) {
        // The document the tab waited for is answered: it comes now
        // (flow-01). Or it is a hop, which the driver reports finished
        // before the next is asked. The answer of another navigation ends
        // no wait for this one (the fourth review of #112).
        this.sending = followed ? { ...this.sending, redirected: true } : null;
        const { sending } = this;
        if (sending !== null && !/^https?:/i.test(redirectTarget(response) ?? 'http:')) {
          // No request follows to what is no web address, and of one Firefox
          // hands to an app it knows (`mailto:`) its driver does not even say
          // that it failed: the page stays, and waits for nothing (F300).
          setTimeout(() => {
            if (this.sending === sending) {
              this.sending = null;
              this.silent = asked;
              this.wentToApp(asked);
            }
          }, SILENT_REDIRECT_MS).unref();
        }
      }
      return;
    }
    const kind = asked.resourceType();
    const contentType = response.headers()['content-type'];
    const wanting = this.filters.filter((filter) =>
      matchesContentType(contentType, filter.content_types),
    );
    if ((kind === 'xhr' || kind === 'fetch') && wanting.length > 0) {
      // The data belongs to the page that asked for it, whichever the tab is
      // on when it comes, and to none where another page took that one's
      // state over meanwhile.
      const asker = this.askedIn.get(asked);
      const state = asker?.state ?? this.document;
      if (asker === undefined ? this.askedEver.has(asked) : asker.turn !== state.turn) {
        return;
      }
      const counts = asker?.wanted ?? new Map<XhrCapture, number>();
      let room = false;
      for (const filter of wanting) {
        const before = counts.get(filter) ?? 0;
        counts.set(filter, before + 1);
        room ||= before < (filter.max_responses ?? DEFAULT_MAX_XHR_RESPONSES);
      }
      const record: RecordedXhr = {
        url: room ? keptText(response.url(), MAX_URL_LENGTH) : '',
        method: keptText(asked.method(), NAME_LIMIT),
        kind,
        status: response.status(),
        contentType: keptText(mediaType(contentType) ?? '', NAME_LIMIT),
        body: null,
        size: 0,
        beyond: !room,
      };
      state.xhr.push(record);
      const most = Math.max(...wanting.map((filter) => filter.max_bytes));
      // The body is read now: after the next navigation the browser no longer holds it.
      const body = room
        ? this.bodyOf(response, most).then(
            (read) => {
              if (read === null) {
                letGoOfBody(response);
                return;
              }
              record.size = read.size;
              // With what may be left of the character the cut goes through (F614).
              record.body = bodyStart(read.body, most + 3);
              const page = asker?.state ?? state;
              page.bytes += record.body.byteLength;
              if (page.bytes > MAX_XHR_BODIES) {
                page.bytes = cutBodies(page.xhr, MAX_XHR_BODIES);
              }
              letGoOfBody(response);
            },
            () => {
              letGoOfBody(response);
            },
          )
        : Promise.resolve();
      state.bodies.push(body);
      asker?.records.push({ xhr: record, body });
    }
  }

  /**
   * The body of an answer, as much of it as is kept at least, read so that
   * an answer much larger unpacked than sent takes no more memory than its
   * limit asks for (see {@link SessionDriver.boundedBody}).
   */
  private async bodyOf(
    response: DriverResponse,
    limit: number,
    signal?: AbortSignal,
  ): Promise<ReadBody | null> {
    const { driver } = this.parts;
    if (driver.boundedBody !== undefined) {
      return driver.boundedBody(response, limit, signal);
    }
    const body = await response.body();
    return { body, size: body.byteLength };
  }

  /** Keeps what the filters ask for of the answers from here on. */
  private wants(filters: readonly (XhrCapture | null)[]): void {
    this.filters = filters.filter((filter): filter is XhrCapture => filter !== null);
    this.parts.driver.wantBodies?.(this.filters.length > 0);
  }

  /** Starts collecting for a new document, for the request's XHR filters. */
  private begin(filters: readonly (XhrCapture | null)[]): void {
    this.wants(filters);
    if (this.document.response !== null) {
      letGoOfBody(this.document.response);
    }
    this.document = newDocument();
    this.freshOnNavigation = 'never';
    // What failed before is no page of this one's (F300).
    this.failure = null;
  }

  /**
   * Reads the page by an expression, bounded as {@link PageSession.answer}.
   *
   * @param hold as {@link PageSession.waitsFor}.
   */
  private read<T>(expression: string, hold = false): Promise<T> {
    return this.answer(() => this.page.evaluate<T>(expression), 1, hold);
  }

  /**
   * Loads `url` in the open tab and waits as asked, or until the browser
   * shows its own error page in place of an error answer to the document.
   * Firefox does so for an error status with an empty body (a proxy's
   * refusal of a plain `http://` target among them) and never fires
   * `load` on its page, so the wait would last to its timeout (F189);
   * Chrome fails the load at once. So it is where the page sent the tab
   * on before its `load` and nothing answered there (F200). The look is
   * the document's URI, read only once either happened
   * ({@link PageSession.mayShowErrorPage}), and never counts against the
   * page as a read that went unanswered.
   */
  private async load(
    url: string,
    options: { waitUntil: LoadState; timeout: number },
  ): Promise<DriverResponse | null | typeof SHOWS_ERROR_PAGE> {
    const page = this.page;
    const state = this.document;
    state.loadAsked = url;
    this.left = null;
    this.stayed = null;
    const until = Date.now() + options.timeout;
    let ended = false;
    // Read anew at every look: the load ends while the look waits.
    const settled = (): boolean => ended;
    const going = page.goto(url, options).catch(async (thrown: unknown) => {
      // The driver may break the load off at the file the page sent the tab
      // to, a moment before it names that file.
      const brokenOff = this.parts.driver.classifyError(thrown).code === 'aborted';
      const grace = Date.now() + RESPONSE_GRACE_MS;
      while (
        brokenOff &&
        this.stayed === null &&
        state.held &&
        state.file === null &&
        Date.now() < grace
      ) {
        await sleep(20);
      }
      if (this.stayed === null) {
        throw thrown;
      }
      return new Promise<never>(() => undefined);
    });
    const done = () => {
      ended = true;
    };
    going.then(done, done);
    const watching = async (): Promise<DriverResponse | null | typeof SHOWS_ERROR_PAGE> => {
      while (!settled()) {
        await sleep(ERROR_PAGE_LOOK_MS);
        const { stayed } = this;
        if (!settled() && stayed !== null) {
          // A page came and sent the tab to a file before it had loaded: the
          // tab stays on it, and the driver's `goto` ends no more (the
          // review of #119).
          if (options.waitUntil !== 'commit') {
            await this.loadsOn(options.waitUntil, Math.max(1, until - Date.now()));
          }
          return stayed.response;
        }
        if (!settled() && state.file !== null) {
          // The address answered with a file the browser saves: no page
          // will come, and Chrome holds a plain `http` download for the
          // person without ending the load (F120). The driver's own words
          // for a load that turns into a download.
          throw new Error('page.goto: Download is starting');
        }
        if (!settled() && state === this.document && this.halfPage() !== null) {
          // Chrome fires no `load` for it, however long it is waited for.
          return this.document.response;
        }
        if (!settled() && (await this.loadsNoFurther(page, options.waitUntil))) {
          return this.document.response;
        }
        // The driver's open tab, not `this.page`: for work of a request that
        // is over, that is its own tab, replaced or not.
        if (settled() || page !== this.parts.driver.page || !this.mayShowErrorPage()) {
          continue;
        }
        const looked = page.evaluate<string>(READ_DOCUMENT_URI);
        const uri = await Promise.race([looked, sleep(ERROR_PAGE_LOOK_MS * 5)]).catch(() => null);
        if (!settled() && typeof uri === 'string' && isBrowserErrorPage(uri)) {
          return SHOWS_ERROR_PAGE;
        }
      }
      // The load ended by itself: its own outcome is the answer.
      return new Promise<never>(() => undefined);
    };
    return Promise.race([going, watching()]);
  }

  /**
   * Waits until a page that sent the tab to a file has loaded as far as
   * asked. Sent there before its `load`, the page never has one: both
   * browsers stop its loading, and only the page says that it is complete.
   * The driver's wait ends at a crash, a closed tab and the time limit.
   */
  private async loadsOn(asked: Exclude<LoadState, 'commit'>, timeout: number): Promise<void> {
    let over = false;
    const driven = this.page.waitForLoadState(asked, { timeout }).finally(() => {
      over = true;
    });
    // Read anew at every look: the wait ends while the look waits.
    const ended = (): boolean => over;
    const said = async (): Promise<void> => {
      while (!ended()) {
        const state = await this.read<string>('document.readyState').catch(() => null);
        if (state === 'complete' || (state === 'interactive' && asked === 'domcontentloaded')) {
          return;
        }
        await sleep(ERROR_PAGE_LOOK_MS);
      }
      return driven;
    };
    try {
      await Promise.race([driven, said()]);
    } finally {
      over = true;
      driven.catch(() => undefined);
    }
  }

  /** Waits until the open tab's network is idle, or until the work that waits is over. */
  private networkIdle(timeout: number): Promise<void> {
    return this.running.idle(timeout, () => this.stale() !== null);
  }

  /** Whether Chrome's debugger saw `address` answer with redirects that end at an app. */
  private leftByRedirect(address: string | null): boolean {
    const hops = this.parts.driver.unansweredRedirects?.() ?? [];
    return (
      address !== null &&
      isAppAddress(hops.at(-1)?.location ?? null) &&
      hops.some((hop) => withoutFragment(hop.url) === withoutFragment(address))
    );
  }

  /**
   * Whether the page has loaded as far as it ever will without the `load`
   * that is waited for: it opened an app's link before it, and no browser
   * fires one after that, driven or not (F290). Chrome stops reading the
   * page, drops the scripts it still waits for and calls it `complete` at
   * once; images it asked for still come. Firefox loads all of it and
   * leaves the page `interactive`: there it is a page that says so while
   * nothing it asked for is on its way, where one that is only slow waits
   * for something. The driver's own word for an idle network does not
   * do: it stands, once given, whatever the page asks for after it. A page
   * a service worker serves there is waited for: what the worker holds back
   * is not told of.
   *
   * Either has to last {@link APP_LINK_HOLD_MS}, on the page of the latest
   * answer, which the browser said it shows: none while the tab waits for
   * another one, and none where that answer brought no page (a redirect to
   * an app, a `204`, one that was broken off). Asked over and over; no read
   * counts as one that went unanswered.
   */
  private async loadsNoFurther(page: DriverPage, asked: LoadState): Promise<boolean> {
    this.wentToAppUntold();
    const state = this.document;
    // Chrome tells its driver of no answer that leads to an app: its
    // debugger saw it (F690).
    state.openedApp ||= this.leftByRedirect(state.sentTo);
    const may = (): boolean =>
      (asked === 'load' || asked === 'domcontentloaded') &&
      this.stale() === null &&
      page === this.parts.driver.page &&
      state === this.document &&
      state.settled !== null &&
      this.awaited() === null &&
      (state.openedApp || (this.parts.driver.appLinksUntold === true && this.onTheWay.size === 0));
    let rests = may();
    if (rests) {
      const { openedApp } = state;
      const looked = page.evaluate<string>(openedApp ? 'document.readyState' : STATE_UNLESS_SERVED);
      const said = await Promise.race([looked, sleep(ERROR_PAGE_LOOK_MS * 5)]).catch(() => null);
      rests =
        may() &&
        (said === (openedApp ? 'complete' : 'interactive') ||
          // Its `load` may have come: the driver's load ends no more all the same.
          (state.appByRedirect && said === 'complete'));
    }
    if (!rests) {
      state.restsSince = null;
      return false;
    }
    state.restsSince ??= Date.now();
    return Date.now() - state.restsSince >= APP_LINK_HOLD_MS;
  }

  /**
   * Whether the tab may by now show the browser's own page in place of the
   * document a load waits for: an error answer arrived (F189), or the page
   * that answered sent the tab on before its `load` (a script or a form
   * that submits itself), and the request for where it went may have
   * failed without an answer. Firefox fires no `load` for its page there
   * either, so the wait would last to its timeout (F200).
   */
  private mayShowErrorPage(): boolean {
    const response = this.document.response;
    if (response === null) {
      return false;
    }
    if (response.status() >= 400) {
      return true;
    }
    const sentTo = this.document.sentTo;
    return (
      !isFollowed(response) &&
      sentTo !== null &&
      withoutFragment(sentTo) !== withoutFragment(response.url())
    );
  }

  /** What a load that ended on the browser's own page says of it (F189, F200). */
  private shownErrorPage(url: string): string {
    const response = this.document.response;
    return response !== null && response.status() >= 400
      ? `the browser could not load ${url}: it answered with an error and shows its own error page`
      : `the browser could not load ${this.document.sentTo ?? url}, where the page sent the tab: it shows its own error page`;
  }

  // --- the document a flow is on (follow-up F21) --------------------------

  /** Keeps the state of a document a flow leaves, for the day the browser brings the page back. */
  private leave(state: DocumentState): void {
    // Work that is over keeps nothing for the flow that runs now (the
    // review of #116), and a file is no page the browser brings back.
    if (this.stale() !== null || state.file !== null) {
      return;
    }
    const address = loadedFrom(state);
    const memory = this.remembered;
    if (address === null || memory === null) {
      return;
    }
    const from = addressKey(address);
    const over = memory.get(from);
    memory.delete(from);
    memory.set(from, state);
    if (over !== undefined && over !== state) {
      // The page at that address is another one now: that one does not come back.
      this.forget(over);
    }
    if (memory.size > SHOWN_LIMIT) {
      const [oldest] = memory;
      if (oldest !== undefined) {
        memory.delete(oldest[0]);
        this.forget(oldest[1]);
      }
    }
    // All the pages left hold as much as one may, the latest first. The one
    // a capture reads keeps what it has.
    cutBodies(
      [...memory.values()]
        .reverse()
        .filter((page) => ![...this.captured].some((held) => held.page === page))
        .flatMap((page) => page.xhr),
      MAX_XHR_BODIES,
    );
  }

  /** Captures the page the tab shows, which keeps its bodies until then. */
  private async holding<T>(capture: () => Promise<T>): Promise<T> {
    const held = { page: this.document, over: false };
    this.captured.add(held);
    try {
      return await capture();
    } finally {
      this.captured.delete(held);
      if (held.over) {
        this.forget(held.page);
      }
    }
  }

  /** Lets go of the bodies of a page that is over; once its capture ends, where one still reads it. */
  private forget(page: DocumentState): void {
    const reading = [...this.captured].find((held) => held.page === page);
    if (reading !== undefined) {
      reading.over = true;
      return;
    }
    cutBodies(page.xhr, 0);
    if (page.response !== null) {
      letGoOfBody(page.response);
    }
  }

  /**
   * Waits until the page shows another document than at the mark.
   *
   * @returns `answered` when a response came with it, `unanswered` when
   * only the address changed (a page the browser kept, or one a script
   * gave another address), `null` when the page was still the same at the
   * limit.
   */
  private async departed(
    since: PageMark,
    limit: number,
  ): Promise<'answered' | 'unanswered' | null> {
    const answered = () => this.document.response !== since.response;
    // While Chrome waits for the document the page at the mark sent the
    // tab to, a new address other than that document's or the browser's
    // own page, nor a page the flow left that the browser brought back, is
    // that page's script changing it (`history.replaceState`, before the
    // navigation began or after): the tab has not left for it (the review
    // of #112).
    const relabeled = () => {
      const pending = this.pending();
      const shown = withoutFragment(this.page.url());
      return (
        pending !== null &&
        pending.from === since.response &&
        shown !== withoutFragment(pending.request.url()) &&
        !isBrowserErrorPage(shown) &&
        this.remembered?.has(addressKey(shown)) !== true
      );
    };
    // The page the way back leaves may still come first: the tab goes back
    // from that one then, to the page at the mark where the keys ask.
    const stays = () => {
      const address = this.page.url();
      const left = this.leaving?.shown ?? null;
      return left === null ? address === since.address : withoutFragment(address) === left;
    };
    for (;;) {
      while (!answered() && (stays() || relabeled())) {
        if (Date.now() > limit) {
          return null;
        }
        await sleep(40);
      }
      // Chrome reports an address the page's script gave itself in its
      // click handler before the navigation the click then asks for: one
      // asked during the grace was that (the second review of #112).
      const grace = Date.now() + RESPONSE_GRACE_MS;
      while (!answered() && !relabeled() && Date.now() < grace) {
        await sleep(20);
      }
      if (answered()) {
        return 'answered';
      }
      if (!relabeled()) {
        return 'unanswered';
      }
    }
  }

  /**
   * The address of the page the tab shows as a new navigation leaves
   * `state`: its own, or, where `state` is a redirect's hop still under way
   * (never a document the tab showed), the page that hop left (the review
   * of #101: a second navigation started while a redirect was pending
   * named its own 302 address, which the tab never showed, so nothing of
   * it was named where it went unanswered).
   */
  private sentOnFrom(state: DocumentState): string | null {
    // A `goto` answered with no page is no document the tab showed either:
    // the tab still shows the page it was sent on from (review of #106).
    return isRedirectHop(state) || state.brokenOff !== null
      ? (state.sentFrom ?? withoutFragment(this.page.url()))
      : loadedFrom(state);
  }

  /**
   * Makes the state of the document the page shows the current one, when
   * the page shows another document than the current state describes and
   * no response announced it: the remembered state of a page the flow has
   * been on, or a state without a response for one it has not.
   *
   * The page says which document it is by the address it was loaded from.
   * The address of the page does not: a script can change it without
   * making another document (`history.pushState`).
   */
  private async adoptShown(back?: { readonly asked: number }): Promise<void> {
    const state = this.document;
    const memory = this.remembered;
    if (memory === null || this.stale() !== null) {
      return;
    }
    const shown = await this.read<{ from: string | null }>(READ_SHOWN).catch(() => null);
    // Work that is over by now adopts nothing (the review of #116).
    if (this.document !== state || this.stale() !== null) {
      // A response arrived meanwhile: the page is a new document after all.
      return;
    }
    const from = withoutFragment(shown?.from ?? this.page.url());
    if (from === loadedFrom(state) && state.file === null) {
      return;
    }
    this.leave(state);
    if (isBrowserErrorPage(from) || isBrowserErrorPage(this.page.url())) {
      // The browser's own error page in place of the page a click or the
      // way back sent the tab to: no document of the site, and where the
      // tab was sent is kept, so that the capture names it (F102).
      this.document = { ...newDocument(), sentTo: state.sentTo };
      return;
    }
    // Only a web page counts as a document that came back: the browser's
    // own pages (a blank one, an error) are nothing a capture describes.
    const adopted =
      memory.get(addressKey(from)) ?? newDocument(/^https?:\/\//i.test(from) ? from : null);
    if (back !== undefined) {
      // A page the way back brought back names nothing it was once sent on
      // to: the tab went there and came back, so that departure was
      // answered (review of #95; Chrome's driver click waits for its
      // navigation to commit, and the way back then restored a page that
      // still named the click's address). A navigation the restored page's
      // own script started since the way back is its own, and named (review
      // of #101).
      adopted.sentTo = this.documentsAsked === back.asked ? null : state.sentTo;
    }
    const target = state.sentTo;
    if (
      // A `goto` answered with no page left no document the tab showed
      // either, and the address that answered it is no address where
      // nothing came; one the page before was sent to since is (reviews of
      // #106).
      (isRedirectHop(state) || state.brokenOff !== null) &&
      state.sentFrom === from &&
      target !== null &&
      /^https?:\/\//i.test(target) &&
      withoutFragment(target) !== from &&
      withoutFragment(target) !== state.brokenOff?.at
    ) {
      // The state left was a redirect's hop, never a document the tab
      // showed: the tab still shows the page it was sent on from, to
      // where the last hop pointed. That address, not the first hop's,
      // is where no answer came (QA round four, sched-01). Only for the
      // page the hop left (a way back from a pending redirect abandoned
      // it), only a web address (what a redirect to `file:` or `data:`
      // names is no site of any request), and never the page the hop left,
      // where its redirect led back to it (review of #95).
      adopted.sentTo = target;
    }
    this.handOver(adopted, from);
  }

  /**
   * Fails a step of a flow that left the page for one the browser could
   * not load: the tab shows the browser's own error page, and the step
   * names where the tab was sent (F102). The flow ends there, and its last
   * page is that address, so that Kage judges it like a `goto` that did
   * not arrive: a refused address is `ssrf_denied`. Chrome's page is at an
   * address of Chrome's own; Firefox's is at the site's, and only its
   * document says what it is (F731).
   */
  private async failIfNotLoaded(): Promise<void> {
    this.failIfHalfPage();
    if (await this.showsErrorPage()) {
      const shown = this.page.url();
      const at = isBrowserErrorPage(shown) ? (this.document.sentTo ?? shown) : shown;
      throw new FlowStepError(
        `navigation_failed: the browser could not load ${at}: it shows its own error page`,
      );
    }
  }

  /**
   * Waits until the page that is on its way is the one the tab shows, and
   * has loaded: the one place that says so, for the watch after a click or a
   * key and for whatever a flow captures (F730, F732). Until a page comes the
   * one before answers, and that one has loaded: an answer, a redirect's
   * too, is no page yet, and the driver's own wait for a `load` is over then.
   *
   * A page whose `load` was heard costs nothing. One that has none (a page
   * the browser kept, its own error page) says itself whether it is ready,
   * and one that was waited for in vain, or that a `wait_for` was met on, is
   * not waited for again.
   *
   * @param until when it ends at the latest, the wait for the page included.
   *   A page is waited for as reads wait for it ({@link PageSession.waitEnds}).
   * @param answersBy for a step's watch, whose own time covers the load: when
   *   the watch ends. A page that has not answered by then is not the step's
   *   to wait for, also where a redirect to it has (F733). Without it a load
   *   has {@link ARRIVAL_LOAD_MS}, from when the first page came, whatever
   *   pages follow it.
   * @returns whether it waited for anything.
   */
  private async whole(until: number, answersBy?: number): Promise<boolean> {
    const over = Math.min(until, this.waitEndsBy ?? Number.POSITIVE_INFINITY);
    let loadsBy = answersBy === undefined ? null : over;
    let waited = false;
    for (;;) {
      const { sending } = this;
      if (sending === null && !this.unsettled() && this.wasWaitedFor()) {
        return waited;
      }
      if (Date.now() >= over) {
        return waited;
      }
      waited = true;
      const came = await this.pageCame(
        sending === null ? (loadsBy ?? over) : Math.min(over, answersBy ?? over),
      );
      if (!came && answersBy !== undefined && sending !== null && this.sending === null) {
        // It answered as the watch ended, and is about to be shown.
        if (this.stale() === null && this.unreadable(true) === null && this.gone === null) {
          continue;
        }
      }
      if (!came || this.document.brokenOff !== null) {
        return waited;
      }
      // The browser's own page for one that did not load has nothing to wait for.
      if (await this.showsErrorPage()) {
        this.document.loadPatience = 0;
        return waited;
      }
      if (sending !== null && this.sending === sending) {
        // The page answers all the same: the tab is not on its way.
        return waited;
      }
      const state = this.document;
      const from = Date.now();
      loadsBy ??= Math.min(over, from + state.loadPatience);
      if (!this.wasWaitedFor()) {
        const loaded = await this.loaded(loadsBy, true);
        // Another may have come meanwhile, or be on its way: it is waited for in turn.
        if (this.document === state && this.sending === null) {
          state.loadPatience = loaded ? 0 : state.loadPatience - (Date.now() - from);
        }
      }
      if (this.stale() !== null || this.unreadable(true) !== null || Date.now() >= loadsBy) {
        return waited;
      }
    }
  }

  /** Notes that the page the tab shows is ready by the caller's own word: a `wait_for` was met on it. */
  private readyForCaller(): void {
    if (this.stale() === null && this.sending === null) {
      this.document.loadPatience = 0;
    }
  }

  /** Whether the document of the open page has loaded, or was waited for as long as it is. */
  private wasWaitedFor(): boolean {
    return this.document.load !== null || this.document.loadPatience <= 0;
  }

  /**
   * Waits for the page the tab was sent to, in both engines: as
   * {@link PageSession.holdForDocument}, which on Chrome waits for no page,
   * and there by a read, which Chrome answers from the next page only.
   *
   * @returns whether the page answers; `false` when `until`, or the time of
   *   the page on its way, came first.
   */
  private async pageCame(until: number): Promise<boolean> {
    const { sending } = this;
    const by = sending === null ? until : Math.min(until, this.waitEnds(sending));
    if (!(await this.holdForDocument(by))) {
      return false;
    }
    if (this.sending !== null && this.parts.driver.readsWaitForCommit === true) {
      const asked = this.read<string>('document.readyState', true).then(
        () => true,
        () => false,
      );
      let timer: NodeJS.Timeout | undefined;
      const late = new Promise<false>((resolve) => {
        timer = setTimeout(
          () => {
            resolve(false);
          },
          Math.max(0, by - Date.now()),
        );
      });
      if (
        !(await Promise.race([asked, late]).finally(() => {
          clearTimeout(timer);
        }))
      ) {
        return false;
      }
    }
    return this.stale() === null && this.unreadable(true) === null && this.gone === null;
  }

  /**
   * Waits until the document the page shows has loaded, by asking the page
   * itself. A driver's wait for `load` does not do: a page that comes back
   * out of the back/forward cache fires none.
   *
   * @param hold as {@link PageSession.waitsFor}.
   * @returns whether it had loaded by the deadline.
   */
  private async loaded(deadline: number, hold = false): Promise<boolean> {
    for (;;) {
      let timer: NodeJS.Timeout | undefined;
      // A page whose script never yields answers no read: the wait still ends.
      const late = new Promise<null>((resolve) => {
        timer = setTimeout(
          () => {
            resolve(null);
          },
          Math.max(250, deadline - Date.now()),
        );
      });
      const state = await Promise.race([
        this.read<string>('document.readyState', hold).catch(() => null),
        late,
      ]).finally(() => {
        clearTimeout(timer);
      });
      if (state === 'complete') {
        return true;
      }
      if (Date.now() >= deadline) {
        return false;
      }
      if (
        this.halfPage() !== null ||
        // Firefox fires no `load` for its own page, nor calls it complete.
        (await this.showsErrorPage()) ||
        (await this.loadsNoFurther(this.page, 'load'))
      ) {
        return true;
      }
      if (hold && (this.gone !== null || this.unreadable(true) !== null)) {
        return false;
      }
      await sleep(40);
    }
  }

  /** Notes which document the page shows, for {@link PageSession.departed}. */
  private mark(): PageMark {
    return { response: this.document.response, address: this.page.url() };
  }

  /**
   * Goes back one entry of the tab and waits for the page before: by the
   * driver, or by `by` when it is given (the persona's keys). One watch for
   * both, for a flow's `back` and for an entry that goes back to click
   * (follow-ups F21, F38, F28): nothing answers for keys, so what the page
   * shows afterwards is all that is known about where they led.
   *
   * @param by what asks the browser to go back in place of the driver. It
   *   asks `last` right before it does: that throws where the page the tab
   *   was on its way to could not be loaded by then.
   */
  private async goBack(
    timeout: number,
    by?: (last: () => void) => Promise<void>,
  ): Promise<WentBack> {
    const entry =
      this.page.entryBefore === undefined
        ? undefined
        : await this.page.entryBefore().catch(() => undefined);
    // A step given up on during a wait moves nothing and notes nothing in
    // the document its flow's final page is read of (the review of #116).
    this.mine();
    if (entry === null || (entry !== undefined && !/^https?:\/\//i.test(entry))) {
      // The tab holds no web page before the open one: the blank page a tab
      // begins with, or the browser's own error page, is none (F96).
      // Nothing moves, by the driver or by the keys.
      return 'nowhere';
    }
    const deadline = Date.now() + timeout;
    // A redirect that led to an answer with no page is over (review of #106).
    const redirecting = isRedirectHop(this.document) && this.document.brokenOff === null;
    if (redirecting) {
      // Going back while a redirect is still under way: the page that comes
      // back names nothing of it (review of #95): the way back broke it
      // off, so its target is no address of this request's any more,
      // whichever page the tab shows once the way back is done.
      this.document.sentFrom = null;
    }
    // What the tab still waits for, or was answered with and does not show
    // yet, is left with the page, whatever the driver tells of it from now
    // on (F351).
    const last =
      this.awaited()?.request ?? (redirecting ? (this.document.response?.request() ?? null) : null);
    const leaving: Leaving | null =
      last === null
        ? null
        : {
            chain: this.beganWith(last),
            to: last.url(),
            answered: this.sending === null && this.unshown !== null,
            shown: null,
            failed: false,
            told: [],
          };
    const asked = this.documentsAsked;
    this.leaving = leaving;
    try {
      // Nobody goes back from the browser's own error page unsaid: it is
      // the end of the click that led there (F734).
      const failIfRefused = () => {
        if (leaving?.failed === true) {
          throw new FlowStepError(
            `navigation_failed: the browser could not load ${leaving.to}: it shows its own error page`,
          );
        }
      };
      const went = await this.wentBack(timeout, deadline, by && (() => by(failIfRefused)));
      if (leaving !== null && leaving.shown !== null && went !== 'overtaken') {
        // That page came as the keys went down, and the tab went back from it.
        failIfRefused();
      }
      // Chrome says what lies before the page: something does.
      return went === 'nowhere' && entry !== undefined ? 'stayed' : went;
    } finally {
      if (leaving !== null && this.leaving === leaving) {
        this.leaving = null;
        if (this.documentsAsked === asked) {
          // The tab did not go back: that navigation is still its own.
          // Of the tab, not of a step that may be given up by now.
          outsideRequest(() => {
            for (const note of leaving.told) {
              note();
            }
          });
        } else {
          // Another navigation took its place in the tab.
          this.leftBehind.add(leaving.chain);
        }
      }
    }
  }

  /** The tab went back: the navigation it left is none of its own any more (F351). */
  private leftForGood(asked: number): void {
    const { leaving } = this;
    if (leaving === null) {
      return;
    }
    this.leaving = null;
    this.leftBehind.add(leaving.chain);
    if (this.sending !== null && this.beganWith(this.sending.request) === leaving.chain) {
      this.sending = null;
    }
    if (this.unshown !== null && this.beganWith(this.unshown.request) === leaving.chain) {
      this.unshown = null;
    }
    if (this.documentsAsked === asked) {
      this.document.sentTo = null;
    }
  }

  /**
   * Whether the tab shows the page a way back was to leave: it came after
   * all, and nothing went back from it (F734).
   */
  private overtaken(): boolean {
    return this.leaving?.shown === withoutFragment(this.page.url());
  }

  /** Goes back and follows the tab, for {@link PageSession.goBack}. */
  private async wentBack(
    timeout: number,
    deadline: number,
    by?: () => Promise<void>,
  ): Promise<WentBack> {
    const abandoning = this.leaving !== null;
    const since = this.mark();
    // A tab that waits for its next document is not asked which one it
    // shows: Chrome's answer would wait for that document, which may never
    // come, and the way back breaks that navigation off (QA round four,
    // flow-01). The way back is then seen by its response or its address.
    const before =
      this.pending() !== null ? null : await this.read<ShownDocument>(READ_SHOWN).catch(() => null);
    const asked = this.documentsAsked;
    const { running } = this;
    const waitedFor = running.now();
    this.mine();
    // Whatever failed before is left by it, with no request to say so.
    this.loadFailed = false;
    this.failure = null;
    this.answerDue = null;
    this.silent = null;
    let brokenOff: Error | null = null;
    if (by === undefined) {
      // The driver is asked for the commit only, and the page itself for
      // the rest: a page that comes back out of the back/forward cache
      // fires no `load`, and the driver's wait for one never ends.
      try {
        await this.page.goBack({ waitUntil: 'commit', timeout });
      } catch (error) {
        // From a page whose next one is still under way the driver's wait
        // sees that load broken off and gives up, while the browser goes back
        // all the same (review of #101, F352): where it went is the page's to
        // say, below.
        if (!abandoning || !(error instanceof Error) || !BROKEN_OFF.test(error.message)) {
          throw error;
        }
        brokenOff = error;
      }
    } else {
      await by();
    }
    let how = await this.departed(since, Math.min(deadline, Date.now() + BACK_SETTLE_MS));
    if (how === null && this.documentsAsked !== asked) {
      // The browser has asked for the page before and holds no answer
      // yet: keys return at once, where the driver waits for the commit.
      if (brokenOff !== null && this.sending === null && this.page.url() === since.address) {
        // The way back itself was broken off, and the tab stays.
        throw brokenOff;
      }
      how = await this.departed(since, deadline);
      if (how === null) {
        return 'unanswered';
      }
    }
    if (how === null) {
      // Neither a response nor another address. The entry before may
      // still be another document at this very address, or an entry the page
      // gave itself with no address of its own, such as a layer it opened,
      // which the way back closed; the page knows.
      // Where it was not asked before, there is nothing to compare: the tab
      // is not read then, since that may wait for the document it waits for.
      const after =
        before === null ? null : await this.read<ShownDocument>(READ_SHOWN).catch(() => null);
      if (this.overtaken() && !(before !== null && after !== null && after.born < before.born)) {
        // Another document than before, but the next one and not the one
        // before: where the tab had nothing to go back to, Firefox goes on
        // with it. It is the tab's page, with the answer it came with (F734).
        // One the browser kept, at that same address, began before the page left.
        return 'overtaken';
      }
      if (
        before === null ||
        after === null ||
        (after.born === before.born && !wentBackWithin(before, after))
      ) {
        if (brokenOff !== null) {
          throw brokenOff;
        }
        return 'nowhere';
      }
      how = 'unanswered';
    }
    if (
      brokenOff !== null &&
      how === 'answered' &&
      noContentStatus(this.document.response) !== null &&
      this.page.url() === since.address
    ) {
      // The site has no page there now: the tab stays.
      throw brokenOff;
    }
    this.leftForGood(asked);
    if (how === 'unanswered') {
      await this.adoptShown({ asked });
      if (before !== null && waitedFor.length > 0) {
        // A page the browser had kept is there without a request that says
        // so: what the page that was left waited for is none of its (F543).
        // An entry of the same document (`pushState`) leaves it running.
        const after = await this.read<{ born: number }>(READ_SHOWN).catch(() => null);
        if (after !== null && after.born !== before.born) {
          running.forget(waitedFor);
        }
      }
    }
    if (await this.loaded(deadline)) {
      return 'arrived';
    }
    this.document.loadPatience = 0;
    return 'unfinished';
  }

  /**
   * The title, text, scripts and frames of the page the tab shows.
   *
   * @param hold as {@link PageSession.waitsFor}: for a result's capture.
   */
  private async observe(hold = false): Promise<PageObservation> {
    const main = this.page.mainFrame();
    const [title, text] = await Promise.all([
      this.answer(() => this.page.title(), 1, hold).catch(() => null),
      this.read<string>(READ_TEXT, hold).catch(() => null),
    ]);
    return {
      title,
      text,
      scriptUrls: [...this.document.scriptUrls],
      frameUrls: this.page
        .frames()
        .filter((frame) => frame !== main)
        .map((frame) => frame.url())
        .filter((url) => url !== '' && url !== 'about:blank' && !url.startsWith('about:srcdoc')),
    };
  }

  /**
   * The answer the browser broke a load off at and its driver names no
   * response for (Chrome's `304` it kept no page for, class-02), at
   * `target`, the load's last address. Only where the document has no
   * response, or only the redirect that led there (QA round four,
   * b85-01): a document that came is no such answer.
   */
  private unshownAnswer(response: DriverResponse | null, target: string): ShownHead | null {
    if (response !== null && !isFollowed(response)) {
      return null;
    }
    return this.parts.driver.unshownAnswer?.(target) ?? null;
  }

  /**
   * The answer that holds no page a load to `url` the driver broke off was
   * answered with: a `204` or `205` the driver names, or a `304` the
   * browser kept no page for (Chrome's), a redirect before either
   * included; `null` for none (a file, a load that failed). Waits a moment
   * for it: Chrome's driver may reject the load before its debugger heard
   * the 304's status (review of #106).
   */
  private async pagelessAnswer(
    url: string,
    state: DocumentState,
  ): Promise<{
    readonly at: string;
    readonly head: ShownHead | null;
    readonly response: DriverResponse | null;
  } | null> {
    const until = Date.now() + RESPONSE_GRACE_MS;
    for (;;) {
      const { response, sentTo } = state;
      if (noContentStatus(response) !== null && response !== null) {
        return { at: withoutFragment(response.url()), head: null, response };
      }
      const head = this.unshownAnswer(response, sentTo ?? url);
      if (head !== null) {
        return { at: withoutFragment(sentTo ?? url), head, response };
      }
      if (Date.now() >= until) {
        return null;
      }
      await sleep(20);
    }
  }

  private async redirects(response: DriverResponse | null): Promise<RedirectHop[]> {
    const hops: RedirectHop[] = [];
    // A redirect the browser was answered with last and did not get beyond
    // (its target could not be loaded) is a hop of the chain too (F102). An
    // answer it shows as the page, whatever its `Location`, is none.
    if (response !== null && isFollowed(response)) {
      hops.push({
        url: response.url(),
        status: response.status(),
        location: response.headers()['location'] ?? null,
      });
    }
    let request: DriverRequest | null = response?.request().redirectedFrom() ?? null;
    while (request !== null && hops.length < 50) {
      const asked = request;
      const answered =
        this.hopAnswers.get(asked) ?? (await this.answer(() => asked.response()).catch(() => null));
      hops.unshift({
        url: request.url(),
        status: answered?.status() ?? 0,
        location: answered?.headers()['location'] ?? null,
      });
      request = request.redirectedFrom();
    }
    return hops;
  }

  // --- behavior ---------------------------------------------------------

  // The hand's reads: one that the page's own navigation cut is a
  // `PageMoved` (F192).
  private readonly surface: PageSurface = {
    metrics: async (): Promise<SurfaceMetrics> => {
      const m = await this.handRead<
        Record<'iw' | 'ih' | 'ow' | 'oh' | 'sy' | 'sh', number> & { box?: ScrollBox | null }
      >(READ_METRICS);
      const window = this.parts.driver.windowOrigin({ width: m.ow, height: m.oh });
      // A window has its side borders left and right and everything else
      // (title, tabs, toolbar) above the page.
      const border = Math.max(0, Math.round((m.ow - m.iw) / 2));
      return {
        origin: { x: window.x + border, y: window.y + Math.max(0, m.oh - m.ih - border) },
        viewport: { width: m.iw, height: m.ih },
        scrollY: m.sy,
        scrollHeight: m.sh,
        box: m.box ?? null,
      };
    },
    wheelReaches: (points: readonly Point[]) =>
      this.handRead<readonly boolean[]>(wheelReachesExpression(points)),
    visibleWords: () => this.handRead<number>(READ_WORDS),
    boxOf: (selector: string) => {
      const consent = consentFindOf(selector);
      if (consent !== null) {
        return this.handRead<Box | null>(consentBoxExpression(consent.find, consent.host));
      }
      return this.handRead<Box | null>(linkExpression(selector.slice(LINK_PREFIX.length)));
    },
    // A page that goes on to the next has no such element any more, and the
    // next one may: who waits for it looks again.
    look: (selector: string, at: Point | null) =>
      this.handRead<ElementLook | null>(lookExpression(selector, at)).catch((thrown: unknown) => {
        if (thrown instanceof PageMoved) {
          return null;
        }
        throw thrown;
      }),
    // A page that went on says so itself: nothing slid there, and it is not the one that was pressed.
    press: (ask: PressAsk) =>
      this.handRead<boolean | null>(pressExpression(ask)).catch((thrown: unknown) => {
        if (thrown instanceof PageMoved) {
          return false;
        }
        throw thrown;
      }),
    goesOn: () => this.pending() !== null,
    painted: (limitMs: number) => this.handRead<boolean>(readPainted(limitMs)),
    heeded: () => this.firstPaint(),
  };

  /**
   * Waits until the browser gives the open page its input
   * ({@link PageSurface.heeded}, F421). It asks nothing while the tab waits
   * for its next document: the read would wait for that one, and a key goes
   * to the page that is there. Nor does it wait again for a document that
   * painted nothing while Chrome held it back.
   */
  private async firstPaint(): Promise<void> {
    const asked = this.lastAsked;
    if (
      this.parts.driver.holdsFirstPaint !== true ||
      this.sending !== null ||
      (asked !== null && asked === this.unpainted)
    ) {
      return;
    }
    let timer: NodeJS.Timeout | undefined;
    const limit = new Promise<null>((resolve) => {
      timer = setTimeout(() => {
        resolve(null);
      }, FIRST_PAINT_WAIT_MS);
    });
    // A page that went away meanwhile is not the one that was waited for.
    const read = this.handRead<boolean | null>(READ_FIRST_PAINT).catch(() => null);
    if ((await Promise.race([read, limit])) === false) {
      this.unpainted = asked;
    }
    clearTimeout(timer);
  }

  /**
   * {@link FlowHost.shows}. A page that is about to be another, or that
   * answers nothing, is not waited for: the key goes to it as before.
   */
  private async pageShows(withinMs: number): Promise<boolean> {
    const ends = Date.now() + withinMs;
    while (this.sending === null) {
      const left = ends - Date.now();
      if (left <= 0) {
        return false;
      }
      const limit = Math.min(SHOWS_LOOK_MS, left);
      const read = this.handRead<unknown>(readShows(limit)).catch(
        // Its next document is looked at as well.
        (thrown: unknown) => !(thrown instanceof PageMoved),
      );
      const said = await Promise.race([read, sleep(limit + SHOWS_BUSY_MS)]);
      this.mine();
      if (said !== false) {
        return true;
      }
    }
    return true;
  }

  /** {@link FlowHost.otherChoice}. A choice that sends the tab to another page was made: that page is not waited for. */
  private async otherChoice(selector: string, value: string): Promise<string | null> {
    const until = performance.now() + CHOICE_LIMIT_MS;
    let over = false;
    const sent = async () => {
      while (!over && this.sending === null) {
        await sleep(CHOICE_LOOK_MS);
      }
      return null;
    };
    const look = () =>
      this.handRead<string | null>(choiceExpression(selector, value)).catch((thrown: unknown) => {
        if (thrown instanceof PageMoved) {
          return null;
        }
        throw thrown;
      });
    try {
      for (;;) {
        this.mine();
        const other = await Promise.race([sent(), look()]);
        if (other === null || performance.now() >= until) {
          return this.sending === null ? other : null;
        }
        await sleep(CHOICE_LOOK_MS);
      }
    } finally {
      over = true;
    }
  }

  /**
   * {@link PageSession.firstPaint} before the driver points.
   *
   * @returns what is left of the time the driver has for it.
   */
  private async leftAfterPaint(timeout: number): Promise<number> {
    const began = performance.now();
    await this.firstPaint();
    return Math.max(1, timeout - (performance.now() - began));
  }

  /**
   * The driver's scroll. One turn of its wheel moves a box in Firefox by no
   * more than the box is high: it is turned again until the page, or the
   * box it is read in, is there or a turn brings it no nearer (F530).
   */
  private async scrollByDriver(depth: number): Promise<void> {
    const { mouse } = this.page;
    const { box, scrollY, scrollHeight, viewport } = await this.surface.metrics();
    const end = box?.end ?? Math.max(0, scrollHeight - viewport.height);
    const target = end * depth;
    let at = box?.at ?? scrollY;
    this.mine();
    if (box != null) {
      // The wheel scrolls what the driver's mouse is over.
      const { x, y, width, height } = box.over;
      await mouse.move(x + width / 2, y + height / 2);
    }
    for (let turn = 0; turn < DRIVER_TURNS; turn += 1) {
      this.mine();
      await mouse.wheel(0, target - at);
      const now = await this.glidedTo(at);
      // One that does not come nearer is at its end, or moves by itself.
      const nearer = now !== null && Math.abs(target - now) < Math.abs(target - at);
      if (!nearer || Math.abs(target - now) < 2) {
        return;
      }
      at = now;
    }
  }

  /**
   * Where the page came to rest after a turn of the wheel at `from`; `null`
   * where it is about to be another. A browser moves a page with the frames
   * it draws: one that draws none stands still with the wheel on its way, so
   * the page is looked at again only once it has drawn (F743).
   */
  private async glidedTo(from: number): Promise<number | null> {
    let last = from;
    for (let looks = 1; ; looks += 1) {
      await Promise.all([sleep(GLIDE_LOOK_MS), this.draws()]);
      const metrics = this.sending === null ? await this.surface.metrics().catch(() => null) : null;
      if (metrics === null) {
        return null;
      }
      const now = metrics.box?.at ?? metrics.scrollY;
      const rests = now === last && (now !== from || looks >= GLIDE_DUE_LOOKS);
      if (rests || looks >= GLIDE_LOOKS) {
        return now;
      }
      last = now;
    }
  }

  /** Waits for two frames of the page, for as long as the step has time; not for one that is about to be another. */
  private async draws(): Promise<void> {
    while (this.sending === null) {
      this.mine();
      // Only a page that says it drew nothing is asked again.
      const drew: unknown = await this.surface.painted(GLIDE_DRAWS_MS).catch(() => null);
      if (drew !== false) {
        return;
      }
    }
  }

  /**
   * The driver's click. It returns once the navigation the click asked for is
   * settled, and Firefox's never is where the site redirects to an app the
   * browser knows (`mailto:`): it would wait out its time (F573). It is over
   * there once the tab waits for that navigation no more
   * ({@link PageSession.silent}) and the page was given the click. Without
   * one the driver may still be waiting for its element, and would click after the step.
   */
  private async clickByDriver(selector: string, timeout: number): Promise<void> {
    const until = performance.now() + timeout;
    await this.firstPaint();
    // Chrome tells how such a navigation ends, and its page is asked nothing.
    const before = this.parts.driver.readsWaitForCommit === true ? null : await this.clicksGiven();
    const { silent } = this;
    this.mine();
    let over = false;
    const clicks = async () => {
      try {
        await this.reads(selector, (read) =>
          this.page.click(read, { timeout: Math.max(1, until - performance.now()) }),
        );
      } finally {
        over = true;
      }
    };
    const goesNowhere = async (seen: number) => {
      for (;;) {
        await sleep(SILENT_LOOK_MS);
        if (this.silent !== null && this.silent !== silent) {
          const now = await this.clicksGiven();
          if (now !== null && now > seen) {
            return;
          }
        }
        if (over) {
          return;
        }
      }
    };
    const clicked = clicks();
    await (before === null ? clicked : Promise.race([clicked, goesNowhere(before)]));
  }

  /** Has the driver act on a selector; one it cannot read itself the browser reads for it. */
  private async reads(selector: string, act: (read: string) => Promise<unknown>): Promise<void> {
    try {
      await act(selector);
    } catch (thrown) {
      if (!isUnknownToDriver(thrown)) {
        throw thrown;
      }
      this.mine();
      await act(forBrowser(selector));
    }
  }

  /** {@link READ_CLICKS}; `null` where the page does not say, which is nothing against it. */
  private clicksGiven(): Promise<number | null> {
    return Promise.race([
      this.page.evaluate<number | null>(READ_CLICKS).catch(() => null),
      sleep(CLICKS_ASK_MS).then(() => null),
    ]);
  }

  /**
   * A read the hand makes (F192). One that fails because its document went
   * away, on a page that asked for a new document or changed its address
   * meanwhile, is a {@link PageMoved}; every other failure is as it was.
   */
  private async handRead<T>(expression: string): Promise<T> {
    const asked = this.documentsAsked;
    const address = this.page.url();
    try {
      return await this.read<T>(expression);
    } catch (thrown) {
      const message = thrown instanceof Error ? thrown.message : String(thrown);
      if (thrown instanceof PageUnanswering || !DOCUMENT_GONE.test(message)) {
        throw thrown;
      }
      const moved = () => this.documentsAsked > asked || this.page.url() !== address;
      if (!moved()) {
        await sleep(MOVED_LOOK_MS);
      }
      throw moved() ? new PageMoved(message, { cause: thrown }) : thrown;
    }
  }

  /**
   * The persona at its mouse and keyboard for one request.
   *
   * @param seed the request's seed; drawn here when the request has none.
   * @param visit whether the request is a visit, which has no step to fail.
   */
  private async human(
    seed: string | undefined,
    visit: boolean,
  ): Promise<{ human: Human; seed: string }> {
    const requestSeed = seed ?? randomBytes(32).toString('hex');
    // The device outlives the request that opens it (the review of #116).
    this.input ??= new GatedInput(await outsideRequest(() => this.parts.driver.openInput()));
    this.profile ??= motorProfile(this.parts.personaSeed);
    this.tempo ??= tempo(this.parts.personaSeed);
    return {
      seed: requestSeed,
      human: new Human({
        device: this.input,
        surface: this.surface,
        profile: this.profile,
        tempo: this.tempo,
        random: new SeededRandom(this.parts.personaSeed, `behavior:${requestSeed}`),
        rest: (ms) => this.rest(ms),
        ...(this.parts.driver.ear === undefined ? {} : { ear: this.parts.driver.ear }),
        cover: {
          on: () => this.covering() !== null || this.behindDialog(),
          lifted: () => this.covering()?.lifted() ?? this.closeVisitDialog(),
          cleared: visit ? () => this.visitMessageCleared() : () => this.pressable(),
          came: () => this.parts.driver.comings?.() ?? 0,
          cameAt: (nth) => this.parts.driver.cameAt?.(nth),
          // The browser may give the keys to a window the display knows nothing new of.
          elsewhere: async () => !(await this.inFront()),
          // The question whether to open an app is told of, and not answered (F413).
          untold: () =>
            this.parts.driver.overPageUntold === true &&
            this.flowTabs !== null &&
            !this.flowTabs.openedApp &&
            this.flowTabs.closing === null,
          mayBe: () => this.flowTabs !== null && this.parts.driver.mayBeBehind?.() === true,
          tabReturns: this.parts.driver.tabReturns ?? true,
          random: () =>
            (this.flowTabs ?? this.visitTabs)?.random() ??
            new SeededRandom(this.parts.personaSeed, `${EMPTY_TAB_LABEL}:${requestSeed}`),
        },
      }),
    };
  }

  /**
   * @param patience the patience the request gave the scrolling; `null` without one, and for a flow.
   * @param scroll how the scrolling of a navigation ended; `null` when none was asked for, and for a flow.
   * @param consent what the persona saw of a consent dialog and answered; `null` when nothing was asked of it, and for a flow.
   */
  private report(
    seed: string,
    counts: BehaviorCounts,
    dwellMs: number,
    entry: EntryReport | null,
    patience: number | null = null,
    scroll: ScrollReport | null = null,
    consent: ConsentReport | null = null,
  ): BehaviorReport {
    return {
      seed,
      profile_id: (this.profile ?? motorProfile(this.parts.personaSeed)).id,
      entry,
      dwell_ms: Math.round(dwellMs),
      ...counts,
      patience_ms: patience,
      scroll_reached: scroll?.reached ?? null,
      scroll_ended_by: scroll?.endedBy ?? null,
      consent,
    };
  }

  /**
   * How the answer to a consent dialog looks at the page (F89): reads in the
   * isolated world, like the hand's own. A page that went away or stopped
   * answering ends the hand's work as it does elsewhere; any other read that
   * fails is logged and taken for nothing seen.
   *
   * @param host the host the request asked for.
   * @param seen called for every look that sees a dialog, before anything is done about it.
   */
  private consentPage(host: string, seen: () => void): ConsentPage {
    const quietly = async <T>(read: () => Promise<T>, otherwise: T): Promise<T> => {
      try {
        return await read();
      } catch (thrown) {
        if (thrown instanceof PageMoved || thrown instanceof PageUnanswering) {
          throw thrown;
        }
        this.parts.log.warn(
          { error: thrown instanceof Error ? thrown.name : 'unknown' },
          'a look for a consent dialog failed: it is taken for none',
        );
        return otherwise;
      }
    };
    return {
      host,
      look: async (ask: ConsentAsk | null, at: string) => {
        const looked = await quietly(
          () =>
            this.handRead<ConsentLook | ConsentElsewhere | null>(consentLookExpression(ask, at)),
          null,
        );
        if (looked !== null && 'platform' in looked && looked.platform !== null) {
          seen();
        }
        return looked;
      },
      onControl: (find: ConsentFind, at: string) =>
        quietly(async () => {
          const device = this.input;
          if (device === null) {
            return false;
          }
          const [pointer, metrics] = await Promise.all([
            device.pointerPosition(),
            this.surface.metrics(),
          ]);
          return this.handRead<boolean>(
            consentAtExpression(
              find,
              { x: pointer.x - metrics.origin.x, y: pointer.y - metrics.origin.y },
              at,
            ),
          );
        }, false),
      shows: (find: ConsentFind, at: string) =>
        quietly<boolean | null>(
          () => this.handRead<boolean>(consentShownExpression(find, at)),
          null,
        ),
      choicesOff: (find: ConsentFind, at: string) =>
        quietly(() => this.handRead<boolean>(consentChoicesOffExpression(find, at)), false),
    };
  }

  /**
   * How far down its document the page is, or the box it is read in where
   * the document stands still, as a share of what can be scrolled: 0 at the
   * top, 1 at the end, and 1 for a document that ends inside its window, of
   * which there is nothing more to see.
   *
   * @param gliding whether the wheel was turned a moment ago. The browser
   *   glides to where a flick sent it, so the page is asked until two looks
   *   in a row find it in the same place.
   * @returns `null` when the page could not be read.
   */
  private async scrolled(gliding: boolean): Promise<number | null> {
    let metrics = await this.surface.metrics().catch(() => null);
    for (let look = 0; gliding && metrics !== null && look < SCROLL_REST_LOOKS; look += 1) {
      await sleep(SCROLL_REST_MS);
      const next = await this.surface.metrics().catch(() => null);
      const rests = next?.scrollY === metrics.scrollY && next.box?.at === metrics.box?.at;
      metrics = next ?? metrics;
      if (rests || next === null) {
        break;
      }
    }
    if (metrics === null) {
      return null;
    }
    const at = metrics.box?.at ?? metrics.scrollY;
    const scrollable = metrics.box?.end ?? metrics.scrollHeight - metrics.viewport.height;
    if (scrollable <= 0) {
      return 1;
    }
    return Math.round(Math.min(1, Math.max(0, at / scrollable)) * 10_000) / 10_000;
  }

  /**
   * Waits until a click has started a new document, then for the state the request names.
   *
   * @param idle asked while no document has come: `true` ends the wait, for
   *   a caller that knows that none will.
   */
  private async afterClick(
    previous: DriverResponse | null,
    until: WaitUntil,
    deadline: number,
    idle: () => boolean = () => false,
    saving: () => boolean = () => false,
  ) {
    const limit = Math.min(deadline, Date.now() + CLICK_NAVIGATION_MS);
    while (this.document.response === previous || this.document.response === null) {
      if (Date.now() > limit || idle()) {
        return false;
      }
      await sleep(40);
    }
    if (noContentStatus(this.document.response) !== null) {
      // No content: no document follows, and no `load` would come
      // (crawl-02: Chrome waited out the request's budget after a back).
      return true;
    }
    const state = WAIT_UNTIL[until];
    if (state !== 'commit') {
      // The driver reports the answer of a download like a page's, and a
      // download fires no `load`: a file the browser began to save ends the
      // wait (F120; Chrome waited out the request's budget).
      let loaded = false;
      const load = this.page
        .waitForLoadState(state, { timeout: Math.max(1, deadline - Date.now()) })
        .finally(() => {
          loaded = true;
        });
      // Read anew at every look: the load ends while the look waits.
      const ended = (): boolean => loaded;
      // An answer with no content after a redirect ends it too: no
      // `load` comes of it (crawl-02).
      const empty = () => noContentStatus(this.document.response) !== null;
      // The page that came may send the tab to a file itself, and stay.
      const stays = () => this.stayed !== null && this.stayed === this.document;
      const { page } = this;
      let rested = false;
      const rests = (): boolean => rested;
      const file = (async () => {
        while (!ended() && !saving() && !empty() && !stays() && !rests()) {
          await sleep(40);
          rested =
            this.halfPage() !== null ||
            // Firefox fires no `load` for its own page (F658).
            (await this.showsErrorPage()) ||
            (await this.loadsNoFurther(page, state));
        }
      })();
      await Promise.race([load, file]);
      if (saving()) {
        load.catch(() => undefined);
        return false;
      }
      if (empty()) {
        load.catch(() => undefined);
        return true;
      }
      if (rests()) {
        load.catch(() => undefined);
        return true;
      }
      if (stays()) {
        load.catch(() => undefined);
        await this.loadsOn(state, Math.max(1, deadline - Date.now()));
        return true;
      }
      await load;
    }
    return true;
  }

  /**
   * Clicks the link to the target on the page that is open, as its reader
   * would, and waits for what the click brings: the page the link leads to,
   * whose times count from the click; nothing, when the page answers the
   * click itself; or no page, when the browser saves the answer as a file.
   *
   * @returns the `Referer` the browser sent for the page that came, or
   *   `null` when there was nothing to click or the click asked for no
   *   document.
   * @throws {ArrivalTimeout} when the page the link leads to was asked for and did not come in time.
   * @throws {NoPage} when the click was answered with no page.
   * @throws {NoContent} when the click was answered with no content (204, 205).
   */
  private async clickThrough(
    target: string,
    until: WaitUntil,
    human: Human,
    deadline: number,
  ): Promise<{ referer: string | null } | null> {
    const selector = LINK_PREFIX + target;
    const previous = this.document.response;
    const asked = this.documentsAsked;
    const before = this.page.url();
    const shown = await this.read<{ born: number }>(READ_SHOWN).catch(() => null);
    this.freshOnNavigation = 'once';
    let onLink = false;
    let missed = 'not_on_link';
    let seen: readonly RevealStep[] = [];
    try {
      // The pointer goes to the link once the page rests from the wheel,
      // and the page is asked what it rests on. A page that moved by itself
      // meanwhile (an image that came, a banner) has moved the link a
      // little: the hand goes again, as a hand does. What it rests on after
      // that lies over the link, and a click there would be a click on
      // that, so the hand does not click.
      for (let attempt = 0; attempt < HOVER_ATTEMPTS && !onLink; attempt += 1) {
        await human.hover(selector);
        onLink = await this.pointerOnLink(target);
      }
    } catch (thrown) {
      if (!(thrown instanceof BehaviorError)) {
        throw thrown;
      }
      // The link went away, or cannot be brought into view.
      missed = thrown.reason;
      seen = thrown.seen;
    }
    if (!onLink) {
      // Rare, and the result says only `fell_back`: the log says why
      // (follow-up F66), so that a crawl that typed what it meant to click
      // can be told from one whose page had no such link.
      this.parts.log.warn(
        { attempts: HOVER_ATTEMPTS, missed, seen },
        'the hand did not come to rest on the link, so it did not click',
      );
      this.freshOnNavigation = 'never';
      return null;
    }
    this.savedEarly = null;
    this.savedEarlyId = null;
    this.savedByClick = null;
    this.stayed = null;
    const { downloads } = this;
    // What the click asks for is what the visit went through (F53).
    this.entering = false;
    try {
      await human.pressButton();
    } catch (thrown) {
      if (!(thrown instanceof InputCovered)) {
        throw thrown;
      }
      this.freshOnNavigation = 'never';
      if (Date.now() >= deadline) {
        throw this.notCome('the time of the navigation ran out before the link was clicked');
      }
      // Something came in front as the button went down: looked at anew.
      return this.clickThrough(target, until, human, deadline);
    }
    const clicked = Date.now();
    // A click is watched for a moment whatever the budget says: whether it
    // asked for a document decides between a link that leads nowhere and a
    // page that is late. A file the browser began to save ends the watch at
    // once: no page will come (F120).
    const limit = Math.max(deadline, clicked + SOFT_NAVIGATION_MS);
    // The driver does not always report the response of such a file: the
    // download itself says it. A download of the page that came (a frame's,
    // or a file it sends the tab to) is no answer (the review of #119). One
    // the page's script saved in place of asking for a document is.
    const saving = () =>
      this.document.file !== null ||
      (this.document.response === previous &&
        (this.savedEarly !== null ||
          (this.downloads !== downloads && this.documentsAsked === asked)));
    // Chrome breaks a click off at a `304` it kept no page for as it does a
    // typed address, and its driver names no response (F260).
    const unkept = (): boolean => {
      const { response, sentTo } = this.document;
      return (
        this.documentsAsked !== asked &&
        this.parts.driver.brokeOff?.() === true &&
        this.unshownAnswer(response === previous ? null : response, sentTo ?? target) !== null
      );
    };
    const idle = () =>
      saving() ||
      unkept() ||
      (Date.now() > clicked + SOFT_NAVIGATION_MS &&
        this.documentsAsked === asked &&
        this.page.url() !== before);
    const arrived = await this.afterClick(previous, until, limit, idle, saving).finally(() => {
      if (this.document.response !== null && this.document.response !== previous) {
        // Times of the result count from the click: that is when the
        // target was asked for. Also for a page that came and did not
        // finish loading in time.
        countFrom(this.document, clicked);
      }
    });
    const late = noContentStatus(this.document.response);
    if (!arrived && late !== null) {
      // No content came at the end of the wait (after a redirect): the
      // answer, not a file (crawl-02).
      throw new NoContent(late, this.document.response?.request().headers()['referer'] ?? null);
    }
    if (!arrived) {
      if (saving()) {
        // The answer was a file: the page that was open stays.
        throw this.savedInstead(previous);
      }
      if (unkept()) {
        throw this.notModified(previous);
      }
      if (this.documentsAsked !== asked) {
        throw this.notCome('the page the link leads to did not answer in time');
      }
      // The click asked for no document: the link leads nowhere in this
      // tab, or the page drew something itself.
      this.freshOnNavigation = 'never';
      return null;
    }
    const empty = noContentStatus(this.document.response);
    if (empty !== null) {
      // The site answered the click with no content: its status is the
      // result's, and the page that was open stays. Not a file: nothing
      // was saved (crawl-02).
      throw new NoContent(empty, this.document.response?.request().headers()['referer'] ?? null);
    }
    const referer = this.document.response?.request().headers()['referer'] ?? null;
    let landed = shown === null || (await this.replaced(shown.born));
    // In Firefox the `load` the page that stays open had ends the wait at a
    // redirect: its target may not have answered yet, and is no file for that.
    for (;;) {
      const hop = this.document.response;
      if (landed || shown === null || saving() || this.sending === null) {
        break;
      }
      if (hop === null || !isFollowed(hop)) {
        break;
      }
      const over = () => saving() || unkept() || this.sending === null;
      if (!(await this.afterClick(hop, until, limit, over, saving))) {
        if (saving() || unkept() || noContentStatus(this.document.response) !== null) {
          break;
        }
        // Broken off: the browser's own page for that may stand there.
        landed = await this.replaced(shown.born);
        if (landed) {
          break;
        }
        throw this.notCome('the page the link leads to did not answer in time');
      }
      landed = await this.replaced(shown.born);
    }
    if (!landed) {
      // An answer came and the page is the document it was: the browser
      // saves the answer as a file, or it held no document. Measured in
      // Chrome 155 and Camoufox 152: the driver reports the response of a
      // download like one of a page, and the page that was open stays.
      // Reported as arrived, the result would be that page under the
      // target's address.
      const late = noContentStatus(this.document.response);
      if (late !== null) {
        // The answer that came while the page was looked at, after a
        // redirect, had no content: not a file (crawl-02).
        throw new NoContent(late, this.document.response?.request().headers()['referer'] ?? null);
      }
      if (unkept()) {
        // A redirect to a `304` Chrome kept no page for (F260).
        throw this.notModified(previous);
      }
      throw this.savedInstead(previous);
    }
    return { referer };
  }

  /**
   * Ends a click the browser answered by saving a file: nothing of the page
   * that stays open is the result, which has the file's address and, where
   * the driver named it, the file's own answer (F225).
   */
  private savedInstead(previous: DriverResponse | null): NoPage {
    const { response, file, fileId } = this.document;
    const own = response !== previous && response !== null ? response : null;
    const saved =
      file !== null
        ? { address: file, id: fileId }
        : this.savedEarly !== null
          ? { address: this.savedEarly, id: this.savedEarlyId }
          : this.savedByClick;
    const address = saved?.address ?? (own === null ? null : withoutFragment(own.url()));
    this.document = newDocument();
    this.document.file = address;
    this.document.fileId = saved?.id ?? null;
    if (own !== null && withoutFragment(own.url()) === address) {
      this.document.response = own;
    }
    this.freshOnNavigation = 'never';
    return new NoPage();
  }

  /** Ends a click Chrome broke off at a `304` it kept no page for: the site's answer, with no page (F260). */
  private notModified(previous: DriverResponse | null): NoContent {
    const { response, sentTo } = this.document;
    this.document = newDocument();
    this.document.sentTo = sentTo;
    if (response !== previous) {
      this.document.response = response;
    }
    this.freshOnNavigation = 'never';
    return new NoContent(304, this.lastAsked?.headers()['referer'] ?? null);
  }

  /**
   * How many entries the persona goes back at most to find a page in the
   * tab ({@link entriesToGoBack}), from what the page says of its tab and
   * what this session has seen the tab show.
   */
  private async entriesBack(wanted: string, reach: number): Promise<number> {
    if (reach <= 0) {
      return 0;
    }
    const tab = await this.read<TabHistory>(READ_TAB).catch(() => null);
    return tab === null
      ? 0
      : entriesToGoBack(tab, wanted, reach, this.shown.has(addressKey(wanted)));
  }

  /** Whether the pointer rests on a link to the target: on the link, and not on something that lies over it. */
  private async pointerOnLink(target: string): Promise<boolean> {
    const device = this.input;
    if (device === null) {
      return false;
    }
    try {
      const [pointer, metrics] = await Promise.all([
        device.pointerPosition(),
        this.surface.metrics(),
      ]);
      return await this.read<boolean>(
        linkAtExpression(target, {
          x: pointer.x - metrics.origin.x,
          y: pointer.y - metrics.origin.y,
        }),
      );
    } catch {
      return false;
    }
  }

  /** Ends an entry whose page did not come in time: nothing of the pages it passed is the result. */
  private notCome(message: string): ArrivalTimeout {
    this.document = newDocument();
    this.freshOnNavigation = 'never';
    return new ArrivalTimeout(message);
  }

  /**
   * Arrives at the target by a click on a link of a page the persona has
   * been reading (spec §10.4, follow-up F28). Nothing is loaded to start
   * from. When the page that is open is that page, its link is clicked
   * there; when the tab holds it a few entries back, the persona goes back
   * to it with the keyboard, as a flow's `back` does, looks at what came
   * back, and clicks there. A page the browser kept costs the site no
   * request. When the tab does not hold the page, or the page no link a
   * reader could click, the target is still to be loaded, by its address
   * (`fell_back`); nothing moves when the browser can say beforehand that
   * the page is not there. The `Referer` is whatever the browser sends for
   * the click; nothing is ever forged.
   *
   * @throws {ArrivalTimeout} when a page that was asked for, going back or by the click, did not come in time.
   */
  private async enter(
    entry: Entry,
    target: string,
    until: WaitUntil,
    human: Human,
    deadline: number,
  ): Promise<EntryReport> {
    const from = entry.from_url;
    const report = (
      outcome: EntryReport['outcome'],
      referer: string | null = null,
      backs: number | null = null,
    ): EntryReport => ({ outcome, from_url: from, referer, backs });
    let backs = 0;
    // Why the link was not clicked, for the log: the result says only
    // `fell_back` (F66). The hand's own misses log themselves.
    const notFound = (missed: 'not_in_tab' | 'no_such_link' | null) => {
      if (missed !== null) {
        this.parts.log.info({ missed, backs }, 'the link of the open page was not clicked');
      }
      this.freshOnNavigation = 'never';
      // How far it went back says what the tab holds only where it stood on
      // the page: a tab that does not hold it there has entries of its own,
      // and so may a page that was clicked on.
      return report('fell_back', null, missed === 'no_such_link' ? backs : null);
    };
    const wanted = plainAddress(from);
    const left = () => Math.max(1, deadline - Date.now());
    // The page says where it is: a script may have given it another address than it was loaded from.
    const address = () => this.read<string>(READ_ADDRESS).catch(() => this.page.url());

    const open = await address();
    // The tab shows a document from before this request. Marked as one, the
    // document the click asks for begins the result, and nothing the page
    // that is left still loads is counted with it.
    this.document = newDocument(/^https?:\/\//i.test(open) ? withoutFragment(open) : null);
    if (wanted === null || plainAddress(open) !== wanted) {
      const reach = wanted === null ? 0 : await this.entriesBack(wanted, entry.max_backs);
      let found = false;
      while (!found && backs < reach) {
        const went = await this.goBack(left(), () => human.goBack(this.shortcutKey));
        if (went === 'nowhere' || went === 'stayed') {
          break;
        }
        if (went !== 'arrived') {
          throw this.notCome(
            `the page ${backs + 1} back in the tab did not come within the time of the navigation`,
          );
        }
        backs += 1;
        // A person looks at the page that came back before doing anything on it.
        await human.dwell(Math.min(human.drawThinking(), left()), { wander: false });
        found = plainAddress(await address()) === wanted;
      }
      if (!found) {
        return notFound('not_in_tab');
      }
    }
    const observation = await this.observe().catch(() => emptyObservation);
    if ((this.document.response?.status() ?? 0) >= 400 || findInterstitial(observation) !== null) {
      // The page came back as an error or shows a wall. Nothing is clicked
      // on it, and nothing is typed after it.
      return report('blocked');
    }
    if ((await this.surface.boxOf(LINK_PREFIX + target)) === null) {
      return notFound('no_such_link');
    }
    if (Date.now() >= deadline) {
      throw this.notCome('the time of the navigation ran out before the link was clicked');
    }
    const arrived = await this.clickThrough(target, until, human, deadline).catch(
      (thrown: unknown) => {
        if (thrown instanceof NoContent) {
          thrown.entry = report('arrived', thrown.referer, backs);
        }
        throw thrown;
      },
    );
    return arrived === null ? notFound(null) : report('arrived', arrived.referer, backs);
  }

  /**
   * Whether the page shows another document than the one that began at the
   * given moment. Asked for a second: a response comes a moment before its
   * document. A page that cannot be read is taken to be another one.
   */
  private async replaced(born: number): Promise<boolean> {
    let same = false;
    for (let look = 0; look < DOCUMENT_LOOKS; look += 1) {
      const now = await this.read<{ born: number }>(READ_SHOWN).catch(() => null);
      if (now !== null && now.born !== born) {
        return true;
      }
      same = now !== null;
      await sleep(40);
    }
    return !same;
  }

  // --- capture ----------------------------------------------------------

  /**
   * Whether the document the tab shows was loaded from an address; `false` where it cannot say.
   *
   * @param hold as {@link PageSession.waitsFor}.
   */
  private async shows(address: string, hold = false): Promise<boolean> {
    if (withoutFragment(this.page.url()) === address) {
      return true;
    }
    // A script may have given the page another address since.
    const shown = await this.read<{ from: string | null }>(READ_SHOWN, hold).catch(() => null);
    return shown?.from != null && withoutFragment(shown.from) === address;
  }

  /**
   * The address of the browser's own error page where the tab shows one now,
   * `null` where it shows another page. A look that meets no document, since
   * the tab goes from one to the next, says neither and is asked again.
   *
   * @param hold as {@link PageSession.waitsFor}.
   */
  private async errorPageShown(hold = false): Promise<string | null> {
    for (let look = 1; ; look += 1) {
      const shown = this.page.url();
      if (isBrowserErrorPage(shown)) {
        return shown;
      }
      try {
        const uri = await this.read<string>(READ_DOCUMENT_URI, hold);
        return isBrowserErrorPage(uri) ? uri : null;
      } catch {
        if (this.refusal(hold) !== null || look >= DOCUMENT_LOOKS) {
          return null;
        }
        await sleep(40);
      }
    }
  }

  /**
   * Reads the page as it is into a page result. Captures a page can notice
   * come last. The browser's own error page is never given as the site's:
   * the tab is looked at before it is read and after, and where that page
   * came meanwhile the capture begins anew, as one of it (F726).
   *
   * @param found the address of the browser's own page, where it came
   *   while an earlier capture read the tab.
   */
  private async capture(
    url: string,
    options: CaptureOptions,
    maxBody: number,
    env: OperationEnv,
    names: CaptureNames,
    extra: {
      readonly error: NavigationError | null;
      readonly observation: PageObservation;
      readonly wait: ChallengeWait;
      readonly behavior: BehaviorReport | null;
      readonly started: number;
      /**
       * Whether the capture goes on without a PDF the browser could not
       * print. Unsaid, for a navigation of its own: only where the page
       * itself holds its print up (F345) or its keys back (F445), so
       * that no other try would do better.
       */
      readonly spareThePdf?: boolean;
      /** Until when a print may wait for its images: no caller waits for the print's whole time whatever came before it (F345, F356). */
      readonly imagesUntil?: number;
      /** Whether the flow the page is the last of failed. */
      readonly failed?: boolean;
      /**
       * When the request's own time is over: what the driver tells of the
       * answer only once its whole body is there waits no longer (F276).
       * The flow's end, by default.
       */
      readonly deadline?: number;
      /**
       * Whether the capture's reads hold for the document the tab waits
       * for, on Firefox as on Chrome: a flow's (F235).
       */
      readonly hold?: boolean;
      /** The file the request was answered with, where it was (F225). */
      readonly saved?: SavedAnswer | null;
    },
    found: string | null = null,
  ): Promise<PageResult> {
    const anew = (page: string) => this.capture(url, options, maxBody, env, names, extra, page);
    // A capture of a request that is over reads nothing of the open tab (F252).
    this.mine();
    this.wentToAppUntold();
    const { driver } = this.parts;
    const page = this.page;
    const state = this.document;
    const hold = extra.hold ?? false;
    // The browser's own error page in place of a document it could not
    // load is no page of the site's: nothing of it is read, and the page is
    // reported where the tab was sent (F102). What the tab showed before is
    // gone, and so is what came with it.
    const shown = page.url();
    // What the capture describes is the state as it is now: a response that
    // arrives while the page is read below belongs to no capture of this
    // navigation (a page that ran out of time stays one). A flow's `goto`
    // the site answered with no page is reported as it stood when the step
    // ended (QA round four, b85-01; the reviews of #106): the tab still
    // shows the page before, nothing of which is reported, and a
    // navigation of that page may take the state over while it is read.
    const pageless = state.brokenOff;
    const seenResponse = pageless === null ? state.response : pageless.response;
    const seenSentTo = state.sentTo;
    const { held, file, savedAt } = state;
    // A page that answers no read is read no further: what it showed is
    // unknown, and the result says why (F103). So is one whose tab waits
    // for a document that did not come within the read limit (flow-01).
    // Nor is anything read of one of which only a part came (F516).
    const unanswering = this.unreadable(hold) ?? (pageless === null ? this.halfPage() : null);
    // Firefox shows its error page under the address it could not load:
    // the document says what it is (F167). Only a tab that had a document
    // can show one in its place.
    // A `goto` answered with no page looks at nothing of the tab: the
    // page before may be the browser's error page, and that is no answer of
    // the `goto`'s (review of #106).
    const errorDocument =
      found !== null ||
      pageless !== null ||
      isBrowserErrorPage(shown) ||
      // A tab whose navigation failed may have shown that page since, and
      // the state it was given for it has no answer (F300).
      (seenResponse === null && this.failure === null) ||
      unanswering !== null
        ? found
        : await this.errorPageShown(hold);
    if (errorDocument !== null && found === null) {
      // The answer it stands for may have been heard during the look.
      return anew(errorDocument);
    }
    const failedThere = pageless === null && (isBrowserErrorPage(shown) || errorDocument !== null);
    // A redirect the browser refused to follow, which its driver never saw
    // (Chrome's to a scheme it does not load): the hops and where the last
    // one pointed, so that the chain check sees the refused hop (F167). A
    // flow `goto`'s were kept: what the driver names now may be a
    // navigation of the page before's (review of #106).
    const unanswered =
      seenResponse !== null
        ? []
        : pageless !== null
          ? [...pageless.unanswered]
          : (driver.unansweredRedirects?.() ?? []);
    const refusedTo = targetOf(unanswered[unanswered.length - 1] ?? null);
    // Where the tab went after its document: the request for a new one,
    // or a redirect's target. Firefox's error page names the address it
    // could not load too, which helps where the request of a script's
    // navigation was never seen (F167).
    const loadedAt = seenResponse === null ? null : withoutFragment(seenResponse.url());
    const sentOn =
      seenSentTo !== null && withoutFragment(seenSentTo) !== loadedAt ? seenSentTo : null;
    const errorTarget = errorDocument === null ? null : errorPageTarget(errorDocument);
    const sentTo = refusedTo ?? sentOn ?? errorTarget ?? seenSentTo;
    // An answer the browser broke the load off at and its driver names no
    // response for (Chrome's `304` it kept no page for), a redirect before
    // it included: its status and head are the site's, its address the
    // result's, nothing of the tab is (class-02, b85-01). A typed
    // address's is looked up now, a flow `goto`'s was kept.
    const unshown = failedThere
      ? null
      : pageless !== null
        ? pageless.head
        : extra.error?.code === 'aborted'
          ? this.unshownAnswer(seenResponse, sentTo ?? url)
          : null;
    const saved = extra.saved ?? null;
    // Of a file behind a redirect the driver may name the redirect only.
    const hopToFile = saved !== null && seenResponse !== null && isFollowed(seenResponse);
    const response = failedThere || unshown !== null || hopToFile ? null : seenResponse;
    const unshownAt = unshown === null ? null : withoutFragment(pageless?.at ?? sentTo ?? url);
    // Where the tab was sent after the document it shows and nothing came
    // back by now: a click to a later site that never answered is that
    // site's timeout, not the shown page's (QA round three, flows-04). The
    // browser's own error page and a refused redirect name it already, and
    // an answer the browser broke off at (a `304` it kept no page for) did
    // answer (review of #85's rebase); where the page before was sent since,
    // that address did not (review of #106).
    // So did a redirect to an app, which Chrome's driver never names (F690).
    // An app's own link (`mailto:`) asks no site for anything.
    const unansweredUrl =
      failedThere ||
      refusedTo !== null ||
      isAppAddress(sentOn) ||
      this.leftByRedirect(sentOn) ||
      (sentOn !== null &&
        (withoutFragment(sentOn) === unshownAt || withoutFragment(sentOn) === saved?.address))
        ? null
        : sentOn;
    // A step of the flow was reported as a timeout of an address, whose
    // request may have failed since (the browser's error page) or been
    // broken off: unless its document came, the page names it all the same,
    // and the timeout is booked there (the second review of #112): also
    // where the tab went elsewhere since, and whatever came of that, whose
    // address is the page's own (the fourth review of #112).
    const named = this.namedUnanswered;
    const namedStill =
      named !== null && (failedThere || loadedAt !== withoutFragment(named)) ? named : null;
    // Where the browser showed its own page in place of an error answer to
    // the very document it names (Firefox, for an error status with an
    // empty body), the answer's status is what the browser saw, and the
    // result says so; nothing else of the answer or the page is kept
    // (F189). Chrome's error page names nothing and its driver no
    // response: its debugger heard the answer, and says its status where
    // it was the answer to the address the tab was sent to (F204).
    const replacedStatus =
      seenResponse !== null &&
      errorTarget !== null &&
      withoutFragment(errorTarget) === loadedAt &&
      seenResponse.status() >= 400
        ? seenResponse.status()
        : failedThere
          ? (driver.replacedStatus?.(sentTo ?? url) ?? null)
          : null;
    // A page the browser brought back from before the flow is a document
    // too, though nothing is known of the response it once came with.
    // An answer with no content (204, 205) holds no page: the tab still
    // shows the page before, which is no page of this request's. Its
    // address is the answer's, and nothing of the page shown is read
    // (F116, crawl-02).
    const empty = noContentStatus(response) !== null;
    // So does an answer whose load failed before the browser showed it: a
    // file it saves (F120), or a document of which too little came in time.
    // The answer's address, head and bytes are the result's. A page that
    // came and failed later (its time ran out on a selector) is still read.
    const unseen =
      extra.error !== null &&
      !failedThere &&
      !empty &&
      response !== null &&
      !isFollowed(response) &&
      (file !== null || !(await this.shows(withoutFragment(response.url()), hold)));
    // Whether the page the tab shows is this result's at all. Where it is
    // not (an answer with no page, one that had not come by now), nothing
    // of it is reported: its address is none the result names, so that no
    // check of the result sees it either (the reviews of #106).
    const own = held && pageless === null && unshown === null && !empty && !unseen;
    const loaded = own && !failedThere && unanswering === null;
    // The last document a result names is the one the page shows, whatever
    // brought it there: Chrome shows a page it had prerendered, and either
    // browser one it kept, without asking for it, and a tab stays on its
    // page where the document it asked for was a file. No script can change
    // where a document was loaded from, so that an address the page shows
    // besides is one a script only wrote (F53).
    // What a step that is over reads is noted nowhere: the flow's last page is read by then (F557).
    const whichShown = async () => {
      const shown = await this.read<{ from: string | null; born: number }>(READ_SHOWN, hold).catch(
        () => null,
      );
      this.mine();
      return shown;
    };
    const listing = loaded && !this.entering;
    if (listing) {
      // From the first look on, any document may be the one that is read.
      this.readingFrom = Math.max(0, this.documentsSince.length - 1);
    }
    const latest = this.documentsSince.at(-1);
    const readFrom = listing ? await whichShown() : null;
    const movedAlready = this.documentsSince.at(-1) !== latest;
    if (listing) {
      this.showsDocument(readFrom?.from ?? null);
    }
    const listed = this.documentsSince.at(-1);
    let domHtml: string | null = null;
    let domTruncated = false;
    let domRead = true as boolean;
    if (options.dom && loaded) {
      const reading = new AbortController();
      const cut = truncateText(
        await this.answer(() => page.content(maxBody, reading.signal), 1, hold).catch(() => {
          domRead = false;
          return '';
        }),
        maxBody,
      );
      reading.abort();
      domHtml = domRead ? cut.text : null;
      domTruncated = cut.truncated;
    }
    // The links are read as the document is: in the isolated world, all in
    // one look. A page that could not be read has none to report.
    const links =
      options.links === true && loaded
        ? await this.read<{ links: PageLink[]; truncated: boolean }>(READ_LINKS, hold).catch(
            () => null,
          )
        : null;
    // What the tab shows by now, not what it may be on its way to.
    const cameSince = loaded ? await this.errorPageShown() : null;
    if (cameSince !== null) {
      return anew(cameSince);
    }
    // Where the driver has no body of the page the tab shows (Firefox's
    // `304` of a page it kept), the engine may read the kept one (browser-05).
    const keptBody = async (shown: DriverResponse): Promise<CapturedBody | null> => {
      this.mine();
      const kept = await driver.keptBody?.(shown, maxBody + 1).catch(() => null);
      return kept == null ? null : captureBody(kept, maxBody);
    };
    // Of a file that broke off nothing more comes (F389).
    const brokeOff = saved?.read.data === null && saved.read.why === 'failed';
    const until = brokeOff
      ? Date.now()
      : this.wholeEnd(extra.deadline ?? this.waitEndsBy ?? Number.POSITIVE_INFINITY);
    const over = new AbortController();
    let told = false as boolean;
    // A file's bytes are read from the browser's download, never asked of the
    // driver: Firefox's holds the answer to such a question back until the
    // file is there to its end (F225).
    const rawBody =
      options.raw && response !== null && file === null
        ? await this.wholeBy(
            () =>
              this.bodyOf(response, maxBody, over.signal).finally(() => {
                told = true;
              }),
            until,
            hold,
          ).then(
            (read) =>
              read === null ? keptBody(response) : captureBody(read.body, maxBody, read.size),
            () => keptBody(response),
          )
        : null;
    // Now, and not once the picture and the PDF took their time too (F464).
    const rawBodyLate = !told;
    over.abort();
    // The head the tab shows, where the driver's says otherwise (F178, F190).
    const readHead = driver.shownHead?.bind(driver);
    const shownHead =
      response === null || readHead === undefined
        ? null
        : await this.answer(() => readHead(response), 1, hold).catch(() => null);
    const headers =
      response === null
        ? toHeaders(unshown?.headers ?? [])
        : toHeaders(
            shownHead?.headers ??
              (await this.answer(() => response.headersArray(), 1, hold).catch(() => [])),
          );
    const seen = await this.redirects(
      failedThere || unshown !== null || hopToFile ? seenResponse : response,
    );
    const redirects = seen.length === 0 && unanswered.length > 0 ? unanswered : seen;
    const xhr = new XhrCollector(options.xhr);
    state.bytes = cutBodies(state.xhr, MAX_XHR_BODIES);
    for (const record of own && !failedThere ? state.xhr : []) {
      if (xhr.wants(record.contentType)) {
        xhr.add(record);
      }
    }

    const sideEffects: SideEffect[] = [];
    const notes: CaptureNote[] = [];
    let screenshot: ArtifactRef | null = null;
    let pdf: ArtifactRef | null = null;
    // A file that cannot be written (the volume is full, or not writable)
    // costs that file and nothing else of the page (F673).
    const unwritten = new Set<CaptureNote['capture']>();
    const write = async (
      capture: CaptureNote['capture'],
      file: string,
      data: Uint8Array,
      type: string,
    ): Promise<ArtifactRef | null> => {
      try {
        return await env.artifacts.write(`${names.prefix}/${names.stamp}-${file}`, data, type);
      } catch (thrown) {
        if (thrown instanceof ArtifactPathError) {
          throw thrown;
        }
        this.parts.log.warn(
          { url, capture, err: thrown },
          'a page is kept without a file that could not be written',
        );
        notes.push({ capture, kind: 'not_taken', message: 'the file could not be written' });
        unwritten.add(capture);
        return null;
      }
    };
    // A renderer that crashes while it paints the page, or one that does
    // not finish within the limit, leaves no artifact: the page is one that
    // does not answer, and the capture says so like any read's (F103).
    const unlessUnanswering = (thrown: unknown): null => {
      if (thrown instanceof PageUnanswering) {
        return null;
      }
      throw thrown;
    };
    const shooting = options.screenshot;
    if (loaded && this.unreadable(hold) === null && shooting !== null) {
      // The driver's picture is of the open tab, whoever asks (F252).
      this.mine();
      const drawn = async () => {
        const shot = await driver.screenshot(shooting);
        if (shot.data.byteLength === 0) {
          // Chrome gives an empty file where the format cannot hold the
          // picture (F578); the page has seen it taken.
          sideEffects.push(...shot.sideEffects);
          throw new ScreenshotUnavailable('the browser gave an empty picture of the page');
        }
        return shot;
      };
      const shot = await this.answer(drawn, ARTIFACT_READS, hold).catch((thrown: unknown) => {
        // The page loaded and was read: only its picture is missing (F333).
        if (thrown instanceof ScreenshotUnavailable) {
          this.parts.log.warn({ url, err: thrown }, 'a page is kept without its screenshot');
          notes.push({ capture: 'screenshot', kind: 'not_taken', message: thrown.message });
          return null;
        }
        return unlessUnanswering(thrown);
      });
      if (shot !== null) {
        const instead = await this.errorPageShown();
        if (instead !== null) {
          return anew(instead);
        }
        // Nobody would ever fetch the file of a step that is over (F557).
        this.mine();
        sideEffects.push(...shot.sideEffects);
        if (shot.cut !== undefined) {
          notes.push({ capture: 'screenshot', kind: 'cut', message: shot.cut });
        }
        const extension = shot.format === 'jpeg' ? 'jpg' : shot.format;
        screenshot = await write(
          'screenshot',
          `screenshot.${extension}`,
          shot.data,
          `image/${shot.format}`,
        );
      }
    }
    let printRefused = false as boolean;
    const printing = options.pdf;
    if (loaded && this.unreadable(hold) === null && printing !== null) {
      this.mine();
      await this.keysToPrint();
      const print = async () => {
        const file = await driver.pdf(
          printing,
          extra.imagesUntil === undefined ? undefined : Math.max(0, extra.imagesUntil - Date.now()),
        );
        if (file.data.byteLength === 0) {
          // No file without content is one (F578).
          throw new PrintUnavailable('the browser gave an empty PDF of the page', true, true);
        }
        return file;
      };
      const printed = await this.answer(print, ARTIFACT_READS, hold).catch((thrown: unknown) => {
        if (thrown instanceof PrintUnavailable && (extra.spareThePdf ?? thrown.began)) {
          printRefused = true;
          this.parts.log.warn(
            { url, err: thrown },
            extra.spareThePdf === true
              ? 'a flow ends without the PDF it asked for'
              : 'a page is kept without the PDF it was asked for',
          );
          notes.push({
            capture: 'pdf',
            kind: 'not_taken',
            message: thrown.message.slice(0, MAX_NOTE_LENGTH),
          });
          if (thrown.sent) {
            // Asked for all the same: the page may have seen the print.
            sideEffects.push('beforeprint', 'afterprint');
          }
          return null;
        }
        return unlessUnanswering(thrown);
      });
      if (printed !== null) {
        const instead = await this.errorPageShown();
        if (instead !== null) {
          return anew(instead);
        }
        this.mine();
        sideEffects.push(...printed.sideEffects);
        if (printed.ignored !== undefined) {
          notes.push({ capture: 'pdf', kind: 'options_ignored', message: printed.ignored });
        }
        pdf = await write('pdf', 'page.pdf', printed.data, 'application/pdf');
      }
    }
    // The page may have moved while it was read: what was read is then of a
    // document this cannot tell from the others (the review of #124's
    // follow-up).
    this.mine();
    if (listing && (movedAlready || this.documentsSince.at(-1) !== listed)) {
      this.documentsCut = true;
    } else if (listing && this.unreadable(hold) === null) {
      const still = await whichShown();
      if (still?.born !== readFrom?.born || still?.from !== readFrom?.from) {
        this.documentsCut = true;
        this.showsDocument(still?.from ?? null);
      }
    }
    // Why the page went unread by the end of the capture: it stopped
    // answering (F103), or the tab waits for a document that did not come
    // in time, which is that address's timeout (flow-01).
    // Kept as it was at the start, when it was: a navigation that ends
    // meanwhile does not make what was never read a page read (review of
    // #112).
    // Nor does one that broke off while it was read stay a page (F516).
    const half = own && state === this.document ? this.halfPage() : null;
    // A flow whose time ended while its page was read keeps what was read
    // of it, and says what is missing (F625).
    const cutOff = unanswering === null && this.unanswering === CAPTURES_OVER;
    const unread = unanswering ?? (cutOff ? null : this.unreadable(hold)) ?? half;
    // A file the browser saved did answer, and what failed since is the
    // page's: it is not booked to the file's site (the review of #119).
    const answeredByFile =
      (extra.error !== null || extra.failed === true || unread !== null) &&
      savedAt !== null &&
      unansweredUrl !== null &&
      withoutFragment(unansweredUrl) === savedAt;
    const finalUrl =
      failedThere || refusedTo !== null
        ? (sentTo ?? url)
        : // A file is at its own address, whatever asked for it: Kage checks
          // the address of every byte it returns.
          saved !== null && /^https?:/i.test(saved.address)
          ? saved.address
          : (unshownAt ??
            // Half a page is at the address that sent it, wherever a
            // redirect led: its status and head are of there (F622).
            (empty || unseen || half !== null || pageless !== null
              ? withoutFragment(response?.url() ?? url)
              : loaded
                ? shown
                : url));
    // Answers only the browser's debugger heard, whose driver names no
    // response: a redirect, an error the browser replaced with its own page
    // (F204) and a `304` it kept no page for.
    for (const hop of redirects) {
      this.answeredDocument(withoutFragment(hop.url));
    }
    if (unshownAt !== null || replacedStatus !== null) {
      this.answeredDocument(unshownAt ?? withoutFragment(sentTo ?? url));
    }
    // An error answer the browser replaced with its own page failed
    // there, however long the wait for it lasted: the timeout of a load
    // that never fired is no answer of the site's (F189).
    const failed: NavigationError | null =
      (replacedStatus !== null &&
      extra.error?.code !== 'navigation_failed' &&
      extra.error?.code !== 'proxy_failed'
        ? {
            code: 'navigation_failed' as const,
            message: `the browser could not load ${sentTo ?? url}: it answered with ${replacedStatus} and shows its own error page`,
            net_error: null,
          }
        : null) ??
      extra.error ??
      // A flow `goto` the site answered with no page reads as the typed
      // address so answered does (QA round four, b85-01).
      pageless?.error ??
      (unread === null
        ? null
        : { code: unread.code, message: unread.message, net_error: unread.net_error ?? null }) ??
      (failedThere
        ? {
            code: 'navigation_failed',
            message: `the browser could not load ${sentTo ?? 'the page the tab was sent to'}: it shows its own error page`,
            net_error: this.failure?.loop ?? null,
          }
        : null);
    const unsaved = failed === null || unread !== null ? null : unsavedFile(seenResponse, failed);
    const failure = unsaved ?? failed;
    const fileBody = saved === null ? null : bodyOfFile(saved);
    // What was asked for and is not there though the site answered (F266).
    // A navigation that failed says why itself. An empty `4xx` the browser
    // replaced with its own page is the site's answer, with no document,
    // where only the site can have sent it (`https`, F615).
    // So is one the browser would have had to save (F704).
    const errorAnswer =
      unsaved !== null ||
      (failure?.code === 'navigation_failed' &&
        replacedStatus !== null &&
        replacedStatus >= 400 &&
        replacedStatus < 500 &&
        /^https:/i.test(finalUrl));
    // Nor has a flow's tab one whose last `goto` was a file, or that went
    // nowhere yet (F633).
    const withoutPage =
      saved !== null ||
      empty ||
      unshown !== null ||
      pageless !== null ||
      errorAnswer ||
      (failure === null && !held);
    const missing: MissingPart[] = [];
    const lacks = (what: MissingPart['what'], there: boolean, reason: MissingPart['reason']) => {
      if (!there) {
        missing.push({ what, reason: withoutPage && what !== 'raw_body' ? 'no_document' : reason });
      }
    };
    if (failure === null || (failure.code === 'aborted' && withoutPage) || errorAnswer) {
      if (options.dom) {
        lacks('dom_html', domHtml !== null && domRead, cutOff ? 'timeout' : 'unreadable');
      }
      if (options.raw || (options.dom && saved !== null && options.file !== false)) {
        lacks(
          'raw_body',
          (saved === null ? rawBody : fileBody) !== null,
          saved?.read.data === null && saved.read.why !== 'failed'
            ? saved.read.why
            : withoutPage
              ? 'no_document'
              : rawBodyLate
                ? 'timeout'
                : 'not_kept',
        );
      }
      if (options.screenshot !== null) {
        lacks(
          'screenshot',
          screenshot !== null,
          unwritten.has('screenshot') ? 'not_kept' : cutOff ? 'timeout' : 'unreadable',
        );
      }
      if (options.pdf !== null) {
        lacks(
          'pdf',
          pdf !== null,
          printRefused
            ? 'print_unavailable'
            : unwritten.has('pdf')
              ? 'not_kept'
              : cutOff
                ? 'timeout'
                : 'unreadable',
        );
      }
    }
    const httpVersion =
      response === null || unanswering !== null
        ? null
        : await this.toldProtocol(response, told, hold);
    this.mine();
    return {
      url,
      final_url: finalUrl,
      status: shownHead?.status ?? response?.status() ?? replacedStatus ?? unshown?.status ?? null,
      http_version: httpVersion,
      headers,
      redirects,
      // A page that stopped answering while it was read is reported as
      // unread: what came of it is a fragment, or nothing (F103).
      title: loaded && unread === null ? extra.observation.title : null,
      dom_html: unread === null && (domRead || !cutOff) ? domHtml : null,
      dom_truncated: unread === null && domTruncated,
      raw_body: saved !== null ? fileBody : unread === null ? rawBody : null,
      download:
        saved !== null && failure?.code === 'aborted' ? { file_name: saved.read.name } : null,
      missing,
      xhr: xhr.responses(),
      xhr_dropped: xhr.dropped,
      console:
        options.console && own && !failedThere
          ? state.console.flatMap((span) => driver.console.since(span.from, span.to))
          : [],
      console_capture: options.console ? 'browser_log' : 'not_requested',
      timing: {
        ttfb_ms: state.ttfb,
        dom_content_loaded_ms: state.domContentLoaded,
        load_ms: state.load,
        total_ms: Date.now() - extra.started,
      },
      challenge: own
        ? challengeSignals(extra.observation, extra.wait)
        : challengeSignals(emptyObservation, NO_WAIT),
      screenshot,
      pdf,
      side_effects: sideEffects,
      capture_notes: notes,
      error: failure,
      behavior: extra.behavior,
      links: unread === null ? (links?.links ?? null) : null,
      links_truncated: unread === null && (links?.truncated ?? false),
      // The address a step was failed for wins over where the page sent the
      // tab since, still unanswered: the timeout is booked to the address
      // that ran out, not to the next (F265).
      ...this.namedDocuments(finalUrl, namedStill ?? (answeredByFile ? null : unansweredUrl)),
    };
  }

  /**
   * Runs one request's work with an input grant of its own, revoked when the
   * request returns (QA round four, input-01): nothing the request started
   * moves the persona's mouse or presses its keys after it ended, in the
   * next request's tab least of all (§16.5, F96). Every step of a flow has
   * a grant inside it, revoked when the step ends. What the tab still loads
   * is seen to then (F261).
   */
  private async granted<T>(work: () => Promise<T>, env: OperationEnv): Promise<T> {
    const grant = childGrant();
    // The request's work carries the use of the tab it is given (F252).
    const request: RequestWork = { use: null, callerLeft: false };
    try {
      return await working.run(request, () => withInputGrant(grant, work));
    } finally {
      // A caller who went away waits for nothing it left loading (F277).
      request.callerLeft = env.signal?.aborted === true;
      // Its time bounds no read once it is over (F273): a read between
      // requests (a state export) waits as it did.
      this.waitEndsBy = null;
      this.capturesEndBy = null;
      try {
        await grant.revoke();
        await outsideRequest(() => this.leaveTab(request));
      } finally {
        // No file outlasts the request that waited for it (F225).
        await this.parts.driver.downloads?.end();
      }
    }
  }

  /**
   * Sees to the load a request leaves behind in its tab (F261). Chrome asks
   * for a page that failed again by itself 1 s, 5 s, 30 s, 60 s later and
   * so on for as long as it shows its own page, and either browser goes on
   * waiting for a page that does not answer, and asks again when the site
   * closes the connection: requests of no attempt. What is stopped, as by
   * the browser's own Stop button:
   *
   * - at once, a load that failed, the request's own typed load that ran
   *   out of its time, a load whose time is over
   *   ({@link PageSession.timeOver}), Chrome's own next try of one that
   *   failed, and whatever is under way when its caller went away (a flow's, F261; a navigation's or a self-test's, F277);
   * - once its time is over, anything younger that the tab still waits for
   *   then, and what the page left there begins by itself afterwards: the
   *   form a last step submitted is let arrive, with the cookies of its
   *   answer;
   * - as it fails, any load of the tab until the next request is given it.
   *
   * A page that arrived is left alone, though it was still loading when
   * the request's time ran out: what it goes on asking for is its own. One
   * that was answered is waited for until the tab shows it or has it to its
   * end ({@link PageSession.unshown}).
   *
   * A stop at once comes when all of the request was read, and before it
   * returns; one that comes later is taken back by the next request
   * ({@link PageSession.takeBack}) and by the context's close, so that none
   * reaches what comes after.
   */
  private async leaveTab(request: RequestWork): Promise<void> {
    const { use } = request;
    if (this.closed || use === null || use !== this.use || use.page !== this.parts.driver.page) {
      return;
    }
    this.idle = true;
    this.flowTabs = null;
    this.visitTabs = null;
    // The tabs its page opened end with it, answered or not (F280); one the
    // page opens from now on is closed as it opens. The load is stopped
    // meanwhile, not after: a tab that does not close is waited for, and
    // Chrome asks again for a page that failed after a second (F261).
    await Promise.all([this.closeOtherTabs(), this.leaveLoad(request, use)]);
  }

  /** Stops the load a request leaves behind, or has it stopped later, as {@link PageSession.leaveTab} says. */
  private async leaveLoad(request: RequestWork, use: TabUse): Promise<void> {
    const waits = this.awaited();
    if (waits === null) {
      if (this.loadFailed || isBrowserErrorPage(use.page.url())) {
        await this.stopLoad(true);
      }
      return;
    }
    if (request.callerLeft || waits.chain === this.overdue) {
      await this.stopLoad(false);
      return;
    }
    await this.seeToIdle(waits);
  }

  /**
   * Stops the load a tab no request has waits for: at once where its time
   * is over, or where the tab shows the browser's own page, whose load is
   * Chrome's asking again by itself; else once its time is over, if the tab
   * still waits for it then (F261).
   */
  private async seeToIdle(waits: Sending): Promise<void> {
    clearTimeout(this.lateStop);
    if (isBrowserErrorPage(this.page.url()) || Date.now() >= this.timeOver(waits)) {
      await this.stopLoad(false);
      return;
    }
    this.lateStop = setTimeout(
      () => {
        if (this.awaited()?.chain === waits.chain) {
          void this.stopLoad(false);
        }
      },
      this.timeOver(waits) - Date.now(),
    );
    // It keeps no process alive that has nothing else to do.
    this.lateStop.unref();
  }

  /** Takes back the stops still to come, and waits for those under way: the tab is another's now (F261). */
  private async takeBack(): Promise<void> {
    this.idle = false;
    clearTimeout(this.lateStop);
    await Promise.all(this.stopping);
  }

  /**
   * Stops what the open tab loads, within {@link STOP_LIMIT_MS}. It never
   * throws: a stop that fails or does not answer in time is logged, and the
   * next request gets a fresh tab, since the stop may still come, to the
   * tab it was meant for.
   *
   * @param failed whether the load failed, rather than being under way.
   */
  private stopLoad(failed: boolean): Promise<void> {
    const { driver, log } = this.parts;
    const url = this.awaited()?.request.url() ?? this.document.sentTo;
    if (this.pending() !== null) {
      // Chrome's tab that waited for a document is replaced, as ever.
      this.tabSpent = true;
    }
    let timer: NodeJS.Timeout | undefined;
    const work: Promise<void> = Promise.race([
      driver.stopLoading(failed),
      new Promise<never>((_resolve, reject) => {
        timer = setTimeout(() => {
          reject(new Error(`the browser did not stop it within ${String(STOP_LIMIT_MS)} ms`));
        }, STOP_LIMIT_MS);
        timer.unref();
      }),
    ])
      .catch((error: unknown) => {
        if (!this.closed) {
          this.tabSpent = true;
          log.warn({ err: error, url }, 'the load a request left behind could not be stopped');
        }
      })
      .finally(() => {
        clearTimeout(timer);
        this.stopping.delete(work);
      });
    this.stopping.add(work);
    return work;
  }

  /** Loads a page, lets the persona behave on it when asked, and captures it. */
  navigate(request: NavigateRequest, env: OperationEnv): Promise<PageResult> {
    return this.granted(() => this.navigateNow(request, env), env);
  }

  /**
   * Refuses a request with a selector that is no CSS to the browser, before
   * anything is asked of a site (F701). The browser says so itself: each
   * engine takes a few of its own, and Firefox's driver would take an XPath
   * for one. A tab that does not answer in time refuses nothing.
   *
   * @param named the selectors, each under the name of its field.
   * @throws {EngineError} `invalid_request`, naming every field that holds none.
   */
  private async refuseNoSelectors(named: readonly (readonly [string, string])[]): Promise<void> {
    if (named.length === 0) {
      return;
    }
    const asked = this.page.evaluate<boolean[]>(takesExpression(named.map(([, text]) => text)));
    const takes = await Promise.race([asked, sleep(SELECTORS_LOOK_MS)]).catch(() => null);
    const wrong = named.filter((_, index) => Array.isArray(takes) && takes[index] === false);
    if (wrong.length > 0) {
      throw new EngineError(
        'invalid_request',
        wrong
          .map(
            ([field, text]) =>
              `${field}: the browser takes ${JSON.stringify(text)} for no CSS selector`,
          )
          .join('; '),
      );
    }
  }

  private async navigateNow(request: NavigateRequest, env: OperationEnv): Promise<PageResult> {
    const { driver } = this.parts;
    const asked = Date.now();
    await this.tabFor(request.tab ?? null);
    if (request.wait.selector != null) {
      await this.refuseNoSelectors([['wait.selector', request.wait.selector]]);
    }
    const page = this.page;
    const started = Date.now();
    const timeout = request.timeout_ms ?? DEFAULT_NAVIGATE_TIMEOUT_MS;
    const deadline = started + timeout;
    const remaining = () => Math.max(1, deadline - Date.now());
    // A read that waits for the tab's next document waits no longer than
    // the request's time, across every navigation of its page (F273).
    this.boundReads(deadline);
    // The request's own time: a patience lengthens it (F276).
    let ownEnd = deadline;
    const behavior = request.behavior ?? null;
    // A still visit is the persona's browser loading the
    // page and nothing else: the input device is never opened, so nothing
    // can be sent through it, and the visit is reported all the same.
    const still = behavior?.mode === 'still' ? stillVisit(behavior) : null;
    const acting =
      behavior === null || still !== null ? null : await this.human(behavior.seed, true);
    const entry = behavior?.entry ?? null;
    const filters = [request.capture.xhr];

    let error: NavigationError | null = null;
    let entryReport: EntryReport | null = null;
    let saved: SavedAnswer | null = null;
    let observation = emptyObservation;
    let wait = NO_WAIT;
    let dwelled = 0;
    let pageless = false;
    const patience = behavior?.patience_ms ?? null;
    let scroll: ScrollReport | null = null;
    // When the looks of an answer under way saw a consent dialog.
    const sightings: number[] = [];
    // What the answer leads to: the tabs its click opens (F338), when its
    // time is over, and the document the persona answered on, with how many
    // the tab had asked for until then (F339).
    const answer: {
      tabs: FlowTabs | null;
      until: number;
      asked: number;
      shows: DriverResponse | null;
    } = { tabs: null, until: 0, asked: 0, shows: null };
    const tabs: FlowTabs | null =
      acting === null
        ? null
        : this.newFlowTabs(
            acting.seed,
            (random) => {
              acting.human.backOnPage(random);
            },
            () => (tabs === null ? Promise.resolve() : this.backToVisit(tabs, answer.until)),
          );
    this.visitTabs = tabs;
    // One may be open over a tab a request before left.
    tabs?.closeStill();
    // The answer to a consent dialog (F89), with a stream of its own.
    const consent =
      acting !== null && behavior?.consent !== undefined
        ? new ConsentHand(
            behavior.consent,
            this.consentPage(new URL(request.url).hostname, () => {
              const now = Date.now();
              sightings.push(now);
              this.boundReads(ownEnd + CONSENT_ANSWER_ALLOWANCE_MS);
              // One time for the dialogs of every site the tab goes through (F313).
              const [first = now] = sightings;
              answer.until = first + CONSENT_ANSWER_ALLOWANCE_MS;
              answer.asked = this.documentsAsked;
              answer.shows = this.document.response;
              if (answer.tabs === null && tabs !== null) {
                tabs.comings = driver.comings?.() ?? 0;
                answer.tabs = tabs;
                this.flowTabs = tabs;
              }
            }),
            acting.human,
            new SeededRandom(this.parts.personaSeed, `consent:${acting.seed}`),
            this.parts.log,
          )
        : null;
    this.begin(filters);
    this.forgetDocuments();
    // Apart from the document's: Kage may judge more of a document than its caller keeps (F88).
    const mostOfFile = request.max_file_bytes ?? request.max_body_bytes ?? DEFAULT_MAX_BODY_BYTES;
    driver.downloads?.begin(mostOfFile);
    try {
      let typed = true;
      // A still visit never clicks its way in: `stillVisit` refused that.
      if (entry !== null && acting !== null) {
        this.entering = true;
        entryReport = await this.enter(
          entry,
          request.url,
          request.wait.until,
          acting.human,
          deadline,
        );
        // What it moved over was the page with the link (F724).
        acting.human.onNewPage();
        typed = entryReport.outcome === 'fell_back';
        if (entryReport.outcome === 'blocked') {
          // Nothing of the page with the link is the result of this request.
          this.begin(filters);
          error = {
            code: 'aborted',
            message: 'the page that holds the link shows an error or a wall',
            net_error: null,
          };
        }
      }
      if (typed) {
        this.begin(filters);
        this.entering = false;
        const arrived = await this.load(request.url, {
          waitUntil: WAIT_UNTIL[request.wait.until],
          timeout: remaining(),
        });
        if (this.document.file !== null) {
          // Firefox's load of an address it sends on to `https` itself ends
          // well though a file answered there.
          throw new NoPage();
        }
        if (arrived === SHOWS_ERROR_PAGE) {
          error = {
            code: 'navigation_failed',
            message: this.shownErrorPage(request.url),
            net_error: null,
          };
        } else if (arrived?.status() === 407) {
          error = {
            code: 'proxy_failed',
            message: 'the proxy refused the credentials of the persona (407)',
            net_error: null,
          };
        }
      }
      error ??= this.halfPage();
      if (error === null) {
        if (request.wait.until === 'network_idle') {
          await this.networkIdle(remaining());
        }
        if (request.wait.selector != null) {
          await this.attached(request.wait.selector, remaining());
        }
        if ((request.wait.extra_ms ?? 0) > 0) {
          await this.rest(Math.min(request.wait.extra_ms ?? 0, remaining()));
        }
      }
    } catch (thrown) {
      if (thrown instanceof EngineError) {
        throw thrown;
      }
      error =
        thrown instanceof NoContent
          ? { code: 'aborted', message: thrown.message, net_error: null }
          : driver.classifyError(thrown);
      if (thrown instanceof NoContent) {
        // The link was clicked and answered: the page was come to by it.
        entryReport = thrown.entry;
      }
      if (error.code === 'navigation_failed') {
        // Of an error answer that promised a page and sent none the driver
        // gives Firefox's name alone: it broke off as any other (F658).
        error = this.halfPage() ?? error;
      }
      if (
        this.document.response === null &&
        this.document.proxyChallenged &&
        error.code === 'navigation_failed' &&
        !error.message.includes(HEAD_CAME)
      ) {
        // The proxy asked for credentials and no document followed: it
        // refused the persona's, whatever name the browser gives the failure,
        // but one that says that an answer came (F646).
        error = { ...error, code: 'proxy_failed' };
      }
      this.loadEnded(error, this.document);
      const state = this.document;
      if (error.code === 'aborted' && !state.held && state.loadAsked !== undefined) {
        // Its answer may be named a moment later.
        await this.pagelessAnswer(request.url, state);
      }
      // The answer with no page is the result as it stands: nothing more is
      // waited for, as the page the tab still shows may go on elsewhere and
      // be answered there (the review of #119).
      pageless = error.code === 'aborted' && (!state.held || state.file !== null);
      await driver.settleAfterFailure(error);
      const answered = this.document;
      const starting = error.code === 'aborted' && /download is starting/i.test(error.message);
      if (starting && answered.file === null && driver.downloads !== undefined) {
        // The driver says so before it names the file.
        const until = Math.min(deadline, Date.now() + FILE_NAMED_MS);
        const unnamed = (): boolean => answered.file === null;
        while (unnamed() && Date.now() < until && env.signal?.aborted !== true) {
          await sleep(40);
        }
        // Never named: held back, which the result says.
        answered.file ??= withoutFragment(answered.sentTo ?? request.url);
      }
      const { file } = answered;
      if (error.code === 'aborted' && file !== null && driver.downloads !== undefined) {
        const read = await driver.downloads.read(
          { address: file, id: () => answered.fileId },
          deadline,
          env.signal,
          request.capture.file ?? (request.capture.dom || request.capture.raw),
        );
        saved = { address: file, read, most: mostOfFile };
        // A file that did not come whole is no answer, as a body is none on
        // the http path (F225).
        if (read.data === null && (read.why === 'timeout' || read.why === 'failed')) {
          const why =
            read.why === 'timeout'
              ? 'did not come whole within the time of the request'
              : 'broke off before it was whole';
          error = {
            code: read.why === 'timeout' ? 'timeout' : 'navigation_failed',
            message: `the file at ${file} ${why}`,
            net_error: null,
          };
        }
      }
    }

    if (!pageless && (error === null || this.document.response !== null)) {
      // The document the request loaded: one that the page's own
      // navigation replaces under the hand is waited for after it (F192).
      const loadedWith = this.document.response;
      try {
        const challenge = await waitForChallenge(
          () => this.observe(),
          error === null
            ? Math.min(request.challenge_wait_ms ?? DEFAULT_CHALLENGE_WAIT_MS, remaining())
            : 0,
          sleep,
        );
        observation = challenge.observation;
        wait = challenge.wait;
        if (error === null) {
          const budget = () => Math.max(0, remaining() - CAPTURE_RESERVE_MS);
          if (acting !== null && behavior !== null) {
            const here = performance.now();
            const wanted =
              behavior.dwell === 'human' ? acting.human.drawDwell() : (request.dwell_ms ?? 0);
            if (patience !== null) {
              // A patience gives the reading its own time past the request's.
              ownEnd = Math.max(deadline, Date.now() + patience + wanted);
              this.boundReads(ownEnd);
            }
            // Only now: the waits above need no hand, and their time is the request's (F443).
            await this.clearVisit();
            // Whether the page went on to another document since the answer
            // was given, by it or a moment after it: that one is waited for
            // as after a click, and the hand comes to it as to any page (F339).
            const wentOn = async (): Promise<boolean> => {
              const { shows } = answer;
              if (
                consent?.report?.answered == null ||
                (this.documentsAsked === answer.asked && this.document.response === shows)
              ) {
                return false;
              }
              // Both drivers tell an answer before the tab shows its document,
              // or saves it as a file and keeps its page; and a redirect is
              // an answer that brings neither yet (F375).
              const limit = Math.min(answer.until, Date.now() + MOVED_SETTLE_MS);
              const told = (): boolean => {
                const { response, settled } = this.document;
                return response === null || response === shows
                  ? this.sending === null
                  : settled !== null || noContentStatus(response) !== null;
              };
              while (!told() && Date.now() < limit) {
                await sleep(40);
              }
              await this.afterClick(
                shows,
                request.wait.until,
                limit,
                // Nothing came of it, and nothing is waited for any more.
                () => this.sending === null && this.document.response === shows,
              ).catch(() => false);
              const { response } = this.document;
              answer.asked = this.documentsAsked;
              answer.shows = response;
              if (response === null || response === shows || noContentStatus(response) !== null) {
                return false;
              }
              acting.human.onNewPage();
              return true;
            };
            // The answer to a consent dialog may begin as that time ends. From
            // when one is seen its reads have the time both bounds of the
            // navigation count for an answer, and the request's own time grows
            // by what the answer took: a page with no dialog has none of it (F89).
            const answering = async (work: () => Promise<boolean>): Promise<boolean> => {
              sightings.length = 0;
              try {
                let acted = false;
                let moved: PageMoved | null = null;
                try {
                  acted = await work();
                } catch (thrown) {
                  // The document the answer was given on may go away under
                  // the looks after it.
                  if (!(thrown instanceof PageMoved) || consent?.report?.answered == null) {
                    throw thrown;
                  }
                  moved = thrown;
                }
                if (answer.tabs !== null && (acted || moved !== null)) {
                  await this.backToVisit(answer.tabs, answer.until);
                }
                const another = await wentOn();
                if (moved !== null && !another) {
                  throw moved;
                }
                return acted || another;
              } finally {
                const [since] = sightings;
                if (since !== undefined) {
                  ownEnd += Date.now() - since;
                  this.boundReads(ownEnd);
                }
              }
            };
            // With a patience the page is here, and what `timeout_ms` had
            // to bound is over: the scrolling ends at its depth or when the
            // patience is used up (follow-up F44). Without one it leaves the
            // dwell its time: at most what the budget has beyond it, which
            // ends every page too long for that at the same moment. The
            // patience starts with the page, so the time an answer to a
            // consent dialog takes comes out of it (F89), and that of the
            // closing of a file window or a message.
            const scrollUntil =
              patience === null
                ? performance.now() + Math.max(0, budget() - wanted)
                : here + patience;
            // A consent dialog is answered before the first turn of the wheel
            // (F89); one that shows only later, between two turns.
            if (consent !== null) {
              await answering(() => consent.first());
            }
            if (behavior.scroll_depth !== undefined && behavior.scroll_depth > 0) {
              const ended = await acting.human.scrollTo(
                behavior.scroll_depth,
                scrollUntil,
                async () =>
                  (await this.clearVisit()) ||
                  (consent !== null && (await answering(() => consent.between()))),
                // A page that opened further down, at a place its address names, is read on from there.
                { upToo: false, comes: true },
              );
              scroll = {
                endedBy: ended === 'deadline' ? (patience === null ? 'budget' : 'patience') : ended,
                reached: await this.scrolled(ended === 'deadline'),
              };
              // What the last turn of the wheel brought into view is looked
              // at too, before the persona rests on the page (F89).
              if (consent !== null) {
                await answering(() => consent.between());
              }
            }
            // The dwell follows in full, past the request's time too: that
            // is the time to reach the page (F626). Only one the persona
            // draws itself keeps to what the budget has.
            dwelled =
              patience === null && behavior.dwell === 'human' ? Math.min(wanted, budget()) : wanted;
            ownEnd = Math.max(ownEnd, Date.now() + dwelled);
            this.boundReads(ownEnd);
            const wander = behavior.wander ?? true;
            await acting.human.dwell(dwelled, { wander, comes: wander });
          } else if ((request.dwell_ms ?? 0) > 0) {
            // A bare load and a still visit rest alike: a plain wait, no hand.
            // In full, however long the page took to come (F626).
            dwelled = request.dwell_ms ?? 0;
            ownEnd = Math.max(ownEnd, Date.now() + dwelled);
            this.boundReads(ownEnd);
            await this.rest(dwelled);
          }
        }
      } catch (thrown) {
        // A page that stopped answering ends its visit here: what was sent
        // is reported, and the capture says why the page is unread (F103).
        // One that moved itself away under the hand (a meta refresh, a
        // script) ends the hand's work too: the tab is given a moment to
        // load where it went, and the capture judges what it shows (F192).
        if (thrown instanceof PageMoved) {
          this.parts.log.info(
            { url: request.url, at: page.url() },
            'the page moved away while the persona read it: its behavior ends there',
          );
          // As after a click: until the new document is answered and has
          // loaded as the request asks, or nothing answers in the moment.
          const limit = Math.min(deadline - CAPTURE_RESERVE_MS, Date.now() + MOVED_SETTLE_MS);
          // What the tab shows then is what the result describes (below).
          await this.afterClick(loadedWith, request.wait.until, limit).catch(() => false);
        } else if (thrown instanceof BehaviorError && thrown.reason === 'window_stays') {
          // The hand does nothing more; the page is there, and is the result.
          this.parts.log.warn({ url: request.url }, thrown.message);
        } else if (!(thrown instanceof PageUnanswering)) {
          throw thrown;
        }
      }
      if (answer.tabs !== null) {
        // The hand is done: what the capture finds is the page alone.
        await this.backToVisit(answer.tabs, answer.until);
        this.flowTabs = null;
      }
      await this.clearVisit();
      if (error === null) {
        // The capture's reads have their reserve past the request's time,
        // and no more (F273).
        this.boundReads(Math.max(ownEnd, Date.now() + CAPTURE_RESERVE_MS));
      }
      if (error === null && (acting !== null || dwelled > 0) && this.unreadable() === null) {
        // The page the result describes is the one the tab shows at the
        // capture: one that moved itself on during the persona's reading
        // or rest has another title by now (F201). What the challenge wait
        // saw stays its own.
        observation = await this.observe().catch(() => observation);
      }
      await Promise.race([Promise.allSettled(this.document.bodies), sleep(BODY_WAIT_MS)]);
    }

    return this.holding(() =>
      this.capture(
        request.url,
        request.capture,
        request.max_body_bytes ?? DEFAULT_MAX_BODY_BYTES,
        env,
        {
          prefix: request.artifact_prefix ?? env.defaultArtifactPrefix,
          stamp: started.toString(36),
        },
        {
          error,
          observation,
          wait,
          behavior:
            acting !== null
              ? this.report(
                  acting.seed,
                  acting.human.counts,
                  dwelled,
                  entryReport,
                  patience,
                  scroll,
                  consent?.report ?? null,
                )
              : still !== null
                ? this.report(still.seed, noInput(), dwelled, entryReport)
                : null,
          started,
          deadline: ownEnd,
          saved,
          // The caller waits since it asked, the wait for a tab included.
          imagesUntil: ownEnd - (started - asked) + NAVIGATION_IMAGES_MS,
        },
      ),
    );
  }

  /** Runs a flow, sending one event per finished step and a final one (spec §10.5). */
  flow(request: FlowRequest, env: OperationEnv, emit: (event: FlowEvent) => void): Promise<void> {
    return this.granted(() => this.flowNow(request, env, emit), env);
  }

  private async flowNow(
    request: FlowRequest,
    env: OperationEnv,
    emit: (event: FlowEvent) => void,
  ): Promise<void> {
    const { driver } = this.parts;
    // A flow starts in a fresh tab, whatever came before it (F96): its
    // first `back` has nowhere to go, and nothing it reads before its own
    // first navigation is of another request.
    const asked = Date.now();
    await this.tabFor(null);
    await this.refuseNoSelectors(
      request.actions.flatMap((action, index) =>
        'selector' in action && action.selector != null
          ? [[`actions[${index}].selector`, action.selector] as const]
          : [],
      ),
    );
    // A read that waits for the tab's next document waits no longer than
    // the flow's time (review of #112).
    const flowEnds = asked + (request.timeout_ms ?? DEFAULT_FLOW_TIMEOUT_MS);
    this.waitEndsBy = flowEnds;
    this.capturesEndBy = flowEnds + (this.parts.flowCapturesMs ?? FLOW_CAPTURES_MS);
    const page = this.page;
    // A tab the flow's page opens is the flow's until the flow ends (F184).
    // The flow's seed, drawn here when the request has none, is reported once
    // anything was drawn from it.
    const seed = request.behavior?.seed ?? randomBytes(32).toString('hex');
    const tabs = this.newFlowTabs(
      seed,
      (random) => {
        acting.current?.human.backOnPage(random);
      },
      () => this.keepFront(this.flowLeft()),
    );
    this.flowTabs = tabs;
    const started = Date.now();
    const prefix = env.defaultArtifactPrefix;
    const acting: { current: { human: Human; seed: string } | null } = { current: null };
    let captures = 0;
    // Every filter the flow can ask with is known before it starts, so the
    // bodies they want are read as the pages load.
    const filters = [
      request.capture.xhr,
      ...request.actions.map((action) => (action.action === 'extract' ? action.capture.xhr : null)),
    ];
    this.wants(filters);
    this.freshOnNavigation = 'always';
    const left = new Map<string, DocumentState>();
    this.remembered = left;
    const snapshot = async (
      options: CaptureOptions,
      error: NavigationError | null,
      last: { readonly failed: boolean } | null = null,
      endsBy = flowEnds,
    ) => {
      const look = async () => {
        const brokenOff = this.document.brokenOff;
        if (
          brokenOff === null
            ? loadedFrom(this.document) !== null &&
              !isBrowserErrorPage(page.url()) &&
              // A file may come from the very address of the page that asked.
              (withoutFragment(page.url()) !== loadedFrom(this.document) ||
                this.document.file !== null) &&
              // While Chrome waits for the tab's next document, a new address
              // of the page the tab was sent on from is that page's script's:
              // the document is still the one it was (the review of #112). A
              // redirect's hop is no document the tab shows.
              (this.waitsFor(true) === null || isRedirectHop(this.document))
            : // A `goto` the site answered with no page leaves the tab on the
              // page before by design, and that answer is the flow's page
              // (b85-01) while the tab shows what it did then: a step no
              // watch saw, or a script, may have changed that since (review
              // of #106).
              withoutFragment(page.url()) !== brokenOff.shownAt
        ) {
          // The address is not the one this document was loaded from: a
          // script gave the page another, or the browser brought back a page
          // it had kept without a step of the flow asking for it.
          await this.adoptShown();
        }
      };
      // A navigation under way is waited for as Chrome's reads wait for it,
      // in Firefox too (F235): the page captured is the one it led to, or
      // that address's timeout, never the page before it.
      await this.holdForDocument();
      // Which page the tab shows is looked at before the bodies of what it
      // fetched are waited for and after: an answer that came meanwhile, to
      // where that page went, is not its own (the review of #119). An
      // answer with no page is reported as it stood, with no such wait.
      await look();
      // What a step sent the tab to is captured once it has loaded, also
      // where no watch of the step saw it come (F732).
      if (await this.whole(endsBy - CAPTURE_RESERVE_MS)) {
        await look();
      }
      const until = Date.now() + BODY_WAIT_MS;
      let waited: DocumentState | null = null;
      while (
        this.document !== waited &&
        this.document.brokenOff === null &&
        (waited === null || Date.now() < until)
      ) {
        waited = this.document;
        await Promise.race([Promise.allSettled(waited.bodies), sleep(until - Date.now())]);
        await look();
      }
      captures += 1;
      const pageless = this.document.brokenOff !== null;
      // A `goto` the site answered with no page was asked for at its own
      // address: the tab's is the page before or `about:blank`, and Kage
      // takes the page's `url` for where the answer came from (review of
      // #106).
      const url = this.document.brokenOff?.url ?? page.url();
      // Nothing of the page the tab still shows after a `goto` answered
      // with no page, its challenge signals included: no check of the
      // capture sees its address (review of #106).
      const observation = pageless
        ? emptyObservation
        : await this.observe(true).catch(() => emptyObservation);
      // Every page the flow captures is kept up to the flow's bound, as a
      // navigation's is (QA round three extract-07, which extract-04 asked for).
      return this.holding(() =>
        this.capture(
          url,
          options,
          request.max_body_bytes ?? DEFAULT_MAX_BODY_BYTES,
          env,
          { prefix, stamp: `${started.toString(36)}-${captures}` },
          {
            error,
            observation,
            wait: NO_WAIT,
            behavior: null,
            started,
            spareThePdf: last !== null,
            imagesUntil: flowEnds + CAPTURE_RESERVE_MS,
            failed: last?.failed === true,
            hold: true,
          },
        ),
      );
    };
    /** A step's capture, whose own time ends it too: the wait for a load leaves it what it needs. */
    const within = (options: CaptureOptions, timeout: number) =>
      snapshot(options, null, null, Math.min(flowEnds, Date.now() + timeout));
    const nothing: CaptureOptions = {
      dom: false,
      raw: false,
      xhr: null,
      console: false,
      screenshot: null,
      pdf: null,
    };
    const host: FlowHost = {
      human: async () => {
        acting.current ??= await this.human(seed, false);
        return acting.current.human;
      },
      log: this.parts.log,
      typos: request.behavior?.typos ?? false,
      goto: async (url, timeout) => {
        // A driver's click that no pace watched may have left for an
        // address the browser could not load: the flow ends there, where
        // the tab was sent, before it goes anywhere else (F102).
        await this.failIfNotLoaded();
        // The page the tab shows as it is sent on: a redirect's hop of
        // this `goto` names where it went for that page only (review of #95).
        const left = this.sentOnFrom(this.document) ?? withoutFragment(page.url());
        this.leave(this.document);
        const state = newDocument();
        state.sentFrom = left;
        this.document = state;
        let arrived: DriverResponse | null | typeof SHOWS_ERROR_PAGE;
        try {
          arrived = await this.load(url, { waitUntil: 'load', timeout });
        } catch (thrown) {
          const error = driver.classifyError(thrown);
          this.loadEnded(error, state);
          state.loadPatience = 0;
          // A goto its flow gave up on waits for nothing of the open tab (F252).
          this.mine();
          await driver.settleAfterFailure(error);
          // Sampled before the wait for the answer: a navigation of the page
          // before may be under way by its end (review of #106).
          const unanswered = driver.unansweredRedirects?.() ?? [];
          const answer = error.code === 'aborted' ? await this.pagelessAnswer(url, state) : null;
          // A step given up on during that wait notes no answer (the review
          // of #116).
          this.mine();
          if (answer !== null) {
            // The site answered with no page (a `204` or `205`, a `304` the
            // browser kept no page for), a redirect before it included: the
            // step went where it was sent, as a typed address does, and the
            // capture reports the answer (QA round four, b85-01), as it
            // stands now (review of #106). Only while the state is still
            // the `goto`'s: a navigation of the page before that was
            // answered meanwhile made a document of its own, which the tab
            // is on now.
            if (this.document === state) {
              state.brokenOff = {
                error,
                url: withoutFragment(url),
                at: answer.at,
                head: answer.head,
                response: answer.response,
                unanswered,
                shownAt: withoutFragment(page.url()),
              };
            }
            return;
          }
          const unsaved = unsavedFile(state.response, error);
          if (unsaved !== null && error.code === 'aborted' && this.document === state) {
            // Firefox stays on the page before: the capture reports the
            // answer, as it does one with no page (F704).
            state.brokenOff = {
              error: unsaved,
              url: withoutFragment(url),
              at: withoutFragment(state.response?.url() ?? url),
              head: null,
              response: state.response,
              unanswered,
              shownAt: withoutFragment(page.url()),
            };
          }
          const { code, message } = unsaved ?? error;
          throw new Error(`${code}: ${message}`, { cause: thrown });
        }
        if (arrived === SHOWS_ERROR_PAGE) {
          const shown = {
            code: 'navigation_failed' as const,
            message: this.shownErrorPage(url),
            net_error: null,
          };
          const { message } = unsavedFile(this.document.response, shown) ?? shown;
          throw new Error(`navigation_failed: ${message}`);
        }
        this.failIfHalfPage();
      },
      back: async (timeout, by) => {
        // The same watch whoever goes back, and for an entry that goes
        // back to click as well (follow-ups F38, F28).
        // A page that the click before led to and that could not be loaded is
        // that step's end, found here where it came after the click's watch:
        // nobody goes back from it unsaid (F734).
        const ends = Date.now() + timeout;
        if (this.failure !== null) {
          await this.settleFailure(ends);
        }
        await this.failIfNotLoaded();
        const went = await this.goBack(Math.max(1, ends - Date.now()), by);
        await this.failIfNotLoaded();
        if (went === 'unanswered') {
          throw new FlowStepError(`the page before did not answer within ${timeout} ms`);
        }
        if (went === 'overtaken') {
          throw new FlowStepError(
            `the tab did not go back: ${page.url()}, where it was on its way to, came first`,
          );
        }
        if (went === 'stayed') {
          throw new FlowStepError(`the tab did not go back: it still shows ${page.url()}`);
        }
        if (went === 'nowhere') {
          throw new FlowStepError(
            `there is no page to go back to: the history of the tab ends at ${page.url()}`,
          );
        }
        if (went === 'unfinished') {
          throw new FlowStepError(`the page before did not finish loading within ${timeout} ms`);
        }
      },
      waitForSelector: async (selector, timeout, forPage = false) => {
        const deadline = Date.now() + timeout;
        // A step that acts is not held for the page the tab waits for.
        if (forPage) {
          await this.heldFor(deadline, `the element ${selector}`);
        }
        // The browser's own error page has no element of the site's: a wait
        // for one fails at once, as a `goto` that met it does (F273, F737),
        // before that page is asked for an element of its own.
        await this.failIfErrorPage();
        const appeared = this.attached(selector, Math.max(1, deadline - Date.now()));
        appeared.catch(() => undefined);
        const failed = this.failsOnErrorPage(deadline);
        try {
          await Promise.race([appeared, failed.at]);
        } finally {
          failed.stop();
        }
        if (forPage) {
          this.readyForCaller();
        }
      },
      failIfNotLoaded: () => this.failIfNotLoaded(),
      notLoaded: async () => {
        await this.settleFailure();
        return this.failIfNotLoaded().then(
          () => null,
          (thrown: unknown) => (thrown instanceof FlowStepError ? thrown.message : null),
        );
      },
      waitForUrl: async (glob, timeout) => {
        // The address is compared here, and the page asked whether it has
        // loaded: the driver's own wait for an address waits for a `load`
        // event as well, which a page out of the back/forward cache never fires.
        const matches = urlMatcher(glob);
        const deadline = Date.now() + timeout;
        let looked = 0;
        while (!matches(page.url())) {
          if (this.gone !== null) {
            // The address of a tab that closed never changes (F624).
            throw new FlowStepError(TAB_CLOSED);
          }
          if (Date.now() >= deadline) {
            throw new Error(`the address ${page.url()} does not match ${glob}`);
          }
          if (Date.now() >= looked + ERROR_PAGE_LOOK_MS) {
            // An address the browser could not load is not waited out (F273).
            looked = Date.now();
            await this.failIfErrorPage();
          }
          await sleep(40);
        }
        await this.settleFailure(deadline);
        await this.failIfErrorPage();
        // Its page is the one the tab was sent to, on Firefox too (F235).
        if (!(await this.loaded(deadline, true))) {
          throw new FlowStepError(
            `the URL matched ${glob}, and its page did not finish loading within ${timeout} ms`,
          );
        }
        // What loaded may be the browser's page for it (F300).
        await this.failIfErrorPage();
        this.readyForCaller();
      },
      waitForNetworkIdle: (timeout) => this.networkIdle(timeout),
      waitForTime: async (ms) => {
        if (!(await this.rest(ms))) {
          throw new FlowStepError(TAB_CLOSED);
        }
      },
      mark: () => this.mark(),
      waitForNavigation: async (since, timeout, left) => {
        // A click or a key may leave the page: by a request for a new
        // document, or, going back, by a page the browser kept. Either
        // shows as a new response or as another address.
        // Whatever is still out as the step's own time ends is no failure of
        // the step's: it did its work, and the capture waits (F733).
        const ends = Date.now() + left - STEP_END_RESERVE_MS;
        const limit = Math.min(Date.now() + timeout, ends);
        const how = await this.departed(since, limit);
        if (how === null) {
          return false;
        }
        if (how === 'unanswered') {
          await this.adoptShown();
        }
        await this.whole(Math.min(limit + ARRIVAL_LOAD_MS, ends), limit);
        await this.failIfNotLoaded();
        return true;
      },
      // What a step reads of the page is of the page the tab was sent to,
      // as on Chrome (F235).
      exists: (selector) => this.read<boolean>(existsExpression(selector), true),
      text: () => this.read<string>(READ_TEXT, true),
      selectState: (selector, value) =>
        this.read<SelectState | null>(selectExpression(selector, value)),
      otherChoice: (selector, value) => this.otherChoice(selector, value),
      noteKeys: async () => {
        await this.handRead<undefined>(NOTE_FOCUS);
      },
      keysPlace: (selector) => this.handRead<KeysPlace>(keysPlaceExpression(selector)),
      allSelected: () => this.handRead<boolean>(READ_ALL_SELECTED),
      shortcutKey: this.shortcutKey,
      dateTaken: async (text) => {
        if (this.sending !== null) {
          return true;
        }
        // A form may go on by itself once its last part is in.
        return this.handRead<boolean>(dateTakenExpression(text)).catch((thrown: unknown) => {
          if (thrown instanceof PageMoved) {
            return true;
          }
          throw thrown;
        });
      },
      pickerOpen: async () =>
        this.parts.driver.pickerTakesKeys === true && (await this.read<boolean>(READ_PICKER)),
      driver: {
        // Asked for after the step's waits: one given up on meanwhile acts
        // no more (the review of #116).
        click: (selector, timeout) => this.clickByDriver(selector, timeout),
        hover: async (selector, timeout) => {
          const left = await this.leftAfterPaint(timeout);
          this.mine();
          await this.reads(selector, (read) => page.hover(read, { timeout: left }));
        },
        fill: async (selector, text, timeout) => {
          this.mine();
          await this.reads(selector, (read) => page.fill(read, text, { timeout }));
        },
        press: async (key) => {
          await this.firstPaint();
          this.mine();
          await page.keyboard.press(key);
        },
        select: async (selector, value, timeout) => {
          this.mine();
          await this.reads(selector, (read) => page.selectOption(read, value, { timeout }));
        },
        scroll: (depth) => this.scrollByDriver(depth),
      },
      extract: (options, timeout) => within(options, timeout),
      screenshot: (options, timeout) => within({ ...nothing, screenshot: options }, timeout),
      pdf: (options, timeout) => within({ ...nothing, pdf: options }, timeout),
      keepFront: (withinMs) => {
        tabs.stills = 0;
        return this.keepFront(withinMs);
      },
      watchInput: (action) =>
        this.watchInput(tabs, action, () => acting.current?.human.counts ?? noInput()),
      heeded: () => this.firstPaint(),
      shows: (withinMs) => this.pageShows(withinMs),
      tabLeft: async () => {
        await sleep(TAB_LOOK_AFTER_MS);
        return leftByTab(
          async () => !(await this.inFront()),
          () => this.inTheWay(tabs),
          sleep,
        );
      },
      openedTabs: () => this.openedTabs(),
      unansweredNavigation: (stepBegan) => {
        // On Firefox too, whose reads did not wait for it (F235).
        const pending = this.waitsFor(true);
        // Only a navigation the step met, under way when it began, whose
        // document's time is over (review of #112): no read is asked.
        // The flow's end bounds the reads only: a navigation asked just
        // before it is not out of time for it (the second review of #112).
        if (pending === null || pending.since > stepBegan || Date.now() < this.timeOver(pending)) {
          return null;
        }
        const why = this.waitingOn(true) ?? this.stopWaiting(pending);
        return `${why.code}: ${why.message}`;
      },
      tabGone: () => this.tabGone(),
      browserEnded: async () => {
        const gone = await this.tabGone();
        return gone === BROWSER_ENDED ? gone : null;
      },
      crashed: () =>
        this.unanswering?.message === RENDERER_CRASHED ? this.unanswering.message : null,
      stepFailed: (error) => {
        // Only a step that failed by that timeout names its address: one a
        // read of the session's own met, and passed on from, names nothing.
        const waited = this.waitedFor;
        if (waited !== null && error.startsWith(`${waited.why.code}: ${waited.why.message}`)) {
          this.namedUnanswered = waited.address;
        }
      },
    };
    try {
      // The final page is read as every step's is: a navigation the page
      // starts meanwhile is a document of its own (review of #106).
      const outcome = await runFlow(request, host, emit, Date.now, env.signal, env.askToAct);
      if (outcome.stopped === true) {
        // Its caller went away (F175): nobody reads a final page, and the
        // tabs the flow's page opened end with it.
        this.flowTabs = null;
        await this.closeOtherTabs();
        return;
      }
      // A PDF the browser could not print takes nothing else of the final
      // page with it (the review of #116).
      const result = await this.withTabGone(
        await snapshot(request.capture, null, { failed: !outcome.ok }),
      );
      // The tabs the flow's page opened end with the flow, before it is
      // reported done (F184).
      this.flowTabs = null;
      await this.closeOtherTabs();
      const done = acting.current;
      emit({
        type: 'final',
        ok: outcome.ok,
        result,
        behavior:
          done === null && !tabs.drawn()
            ? null
            : this.report(seed, done?.human.counts ?? noInput(), outcome.dwellMs, null),
      });
    } finally {
      this.freshOnNavigation = 'never';
      for (const page of left.values()) {
        if (page !== this.document) {
          this.forget(page);
        }
      }
      this.remembered = null;
      if (this.flowTabs !== null) {
        this.flowTabs = null;
        await this.closeOtherTabs();
      }
    }
  }

  // --- state ------------------------------------------------------------

  async exportState(request: ExportStateRequest): Promise<ExportStateResponse> {
    const held = await this.parts.driver.cookies(request.origin);
    const { cookies, leftOut } = exportedCookies(held, request.origin, new Date());
    if (leftOut > 0) {
      // Never which: a cookie's name is the site's, its value a secret.
      this.parts.log.warn({ cookies: leftOut }, 'the browser keeps cookies no export can carry');
    }
    let local: StorageEntry[] | null = null;
    let session: StorageEntry[] | null = null;
    // Storage is read only from a page that is on the origin already:
    // loading something to get at it would be a visit nobody asked for.
    if (
      request.include_storage === true &&
      httpOrigin(this.page.url()) === new URL(request.origin).origin
    ) {
      const storage = await this.read<{ local: StorageEntry[]; session: StorageEntry[] }>(
        READ_STORAGE,
      ).catch(() => null);
      local = storage?.local ?? null;
      session = storage?.session ?? null;
    }
    return { origin: request.origin, cookies, local_storage: local, session_storage: session };
  }

  async importState(request: ImportStateRequest): Promise<ImportStateResponse> {
    const now = new Date();
    const rejected: RejectedCookie[] = [];
    const deleted: Cookie[] = [];
    let imported = 0;
    const unseen = unseenKeys(await this.parts.driver.cookies(request.origin));
    // The deletion a cookie to be set anew stands right behind.
    let ended: Cookie | null = null;
    for (const [index, cookie] of request.cookies.entries()) {
      const next = request.cookies[index + 1];
      if (
        next !== undefined &&
        isExpired(cookie, now) &&
        !isExpired(next, now) &&
        cookieKey(next) === cookieKey(cookie)
      ) {
        ended = cookie;
        continue;
      }
      const before = ended;
      ended = null;
      const reason =
        importRejection(cookie, request.origin) ??
        (unseen.has(cookieKey(cookie)) ? 'refused_by_browser' : null);
      if (reason !== null) {
        rejected.push({ name: cookie.name, domain: cookie.domain, reason });
        continue;
      }
      // The browser applies its own cookie rules (prefixes, SameSite=None
      // needs Secure, size limits) and says whether it took the cookie.
      const took = await this.parts.driver.setCookie(cookie, before).catch(() => false);
      if (isExpired(cookie, now)) {
        // What it says of a cookie set in the past tells nothing: whether
        // its own is gone is read back.
        deleted.push(cookie);
      } else if (took) {
        imported += 1;
      } else {
        rejected.push({ name: cookie.name, domain: cookie.domain, reason: 'refused_by_browser' });
      }
    }
    if (deleted.length > 0) {
      const left = new Set(
        (await this.parts.driver.cookies(request.origin)).map(toContractCookie).map(cookieKey),
      );
      for (const cookie of deleted) {
        if (left.has(cookieKey(cookie))) {
          rejected.push({ name: cookie.name, domain: cookie.domain, reason: 'expired' });
        } else {
          imported += 1;
        }
      }
    }
    return { imported, rejected };
  }

  // --- self-test --------------------------------------------------------

  private async loadForSelftest(
    target: SelftestPage,
    options: { settleMs: number; timeoutMs: number; publishedSelector: string | null },
  ): Promise<LoadedPage> {
    const { driver } = this.parts;
    const page = this.page;
    const started = Date.now();
    // A read that waits for the tab's next document waits no longer than
    // the page's own time (F273).
    this.boundReads(started + options.timeoutMs + options.settleMs + CAPTURE_RESERVE_MS);
    // A failure of the navigation itself is typed, so that the run knows
    // to load the page once more (F95); a failure in reading a page that
    // arrived stays what it is.
    const state = this.document;
    state.loadAsked = target.url;
    const response = await page
      .goto(target.url, { waitUntil: 'load', timeout: options.timeoutMs })
      .catch(async (thrown: unknown) => {
        const error = driver.classifyError(thrown);
        this.loadEnded(error, state);
        await driver.settleAfterFailure(error);
        throw new NavigationFailed(error, thrown);
      });
    let published: string | null = null;
    const selector = options.publishedSelector;
    if (selector !== null) {
      const left = Math.max(1, started + options.timeoutMs - Date.now());
      published = await page
        .waitForSelector(selector, { state: 'attached', timeout: left })
        .then(() => this.read<string | null>(publishedExpression(selector)))
        .catch(() => null);
    }
    if (options.settleMs > 0) {
      await sleep(options.settleMs);
    }
    const [text, rows, shot] = await Promise.all([
      this.read<string>(READ_TEXT).catch(() => ''),
      this.read<TableRow[]>(READ_ROWS).catch(() => []),
      driver.screenshot({ full_page: false, format: 'png' }).then(
        (result) => result.data,
        () => null,
      ),
    ]);
    return { httpStatus: response?.status() ?? null, text, rows, published, screenshot: shot };
  }

  selftest(request: SelftestRequest, env: OperationEnv): Promise<SelftestResponse> {
    return this.granted(() => this.selftestNow(request, env), env);
  }

  private async selftestNow(
    request: SelftestRequest,
    env: OperationEnv,
  ): Promise<SelftestResponse> {
    // A self-test is a request in the persona's tab like any other: a fresh one (F96).
    await this.tabFor(null);
    return runSelftest({ load: (page, options) => this.loadForSelftest(page, options) }, request, {
      artifacts: env.artifacts,
      artifactPrefix: request.artifact_prefix ?? `${env.defaultArtifactPrefix}/selftest`,
      defaultPages: this.parts.selftestPages,
      now: () => new Date(),
      sleep,
    });
  }

  /** Releases the display's input device. */
  async close(): Promise<void> {
    this.closed = true;
    this.idle = false;
    clearTimeout(this.lateStop);
    await this.input?.close().catch(() => undefined);
    this.input = null;
  }
}
