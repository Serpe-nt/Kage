import type {
  CaptureOptions,
  FlowAction,
  FlowEvent,
  FlowPace,
  FlowRequest,
  PageResult,
  PdfOptions,
  ScreenshotOptions,
} from '@kage/contract';

import { TAB_LEFT, childGrant, movesFocus, withInputGrant, type Human } from '../behavior/index.js';
import type { KeysPlace } from './field.js';
import { SEARCH_GAP_MS, SEARCH_OVER_MS, wayTo, type SelectState } from './select.js';
import type { EngineLog } from '../engine.js';

/** Default budget of one step (spec §10.5). */
export const DEFAULT_STEP_TIMEOUT_MS = 30_000;
/** Default budget of a whole flow. */
export const DEFAULT_FLOW_TIMEOUT_MS = 180_000;
/** Budget kept back for the captures when behavior fills the time: of a navigation, and of a flow. */
export const CAPTURE_RESERVE_MS = 4000;
/**
 * What a human scroll keeps back of its step's time. A page too long for
 * the step is scrolled as far as the time allows; the flick that began just
 * before the scrolling's deadline is finished after it, and the step must
 * still end inside its own budget instead of being failed by it.
 */
export const SCROLL_RESERVE_MS = 2000;
/** How long a click or a key is watched for a navigation it may have started. */
export const NAVIGATION_WATCH_MS = 1200;
/** How long a page that is busy as it is clicked has to say whether the click missed (F739): a step waits for such a page anyhow. */
const BUSY_PAGE_MS = 5000;

/** The longest a flow waits to be let act; the time its step has left where that is less (F388). */
export const PERMIT_WAIT_MS = 10_000;

/** What the error of a step that was not let act begins with. */
const NOT_PERMITTED = 'flow_not_permitted: ';

/**
 * Asks whether the flow may act: Kage writes down that it does before
 * anything is sent that must not be sent twice (F388).
 *
 * @param index the step that is about to act.
 * @param gaveUp aborted when nobody waits for the answer any more: one that comes later lets nothing go on.
 * @returns resolves once the flow may act, and not at all while it may not.
 */
export type AskToAct = (index: number, gaveUp: AbortSignal) => Promise<void>;

/**
 * Which document a page showed at one moment. Taken before an action, it
 * tells afterwards whether the action left the page, however quickly the
 * next one arrived: a look that is only taken after the action has missed
 * a page that was already there.
 */
export interface PageMark {
  /** The response the document came with: the host's own object, compared by identity. */
  readonly response: unknown;
  /** The address of the page. */
  readonly address: string;
}

/** A key that is held for the browser's own shortcuts, by `KeyboardEvent.key`. */
export type ShortcutKey = 'Control' | 'Meta';

/**
 * What the flow executor needs of an open context. The session of
 * engine-core implements it once for both engines.
 */
export interface FlowHost {
  /** The persona at its mouse and keyboard; created at the first human step. */
  human(): Promise<Human>;
  /** Where a step that would not stop in time is written down. */
  readonly log: EngineLog;
  /** Whether typed text gets the occasional typo. */
  readonly typos: boolean;
  goto(url: string, timeoutMs: number): Promise<void>;
  /**
   * Goes back one history entry and waits for the page before: by the
   * driver, or by `by` when it is given (the persona's keys). Either way
   * reports the same thing, because the session looks at the page itself.
   *
   * @param by what asks the browser to go back in place of the driver. It
   *   asks `last` right before it does, which throws where nothing is to go back any more.
   * @throws when there is no entry to go back to, or the page before did not come in time.
   */
  back(timeoutMs: number, by?: (last: () => void) => Promise<void>): Promise<void>;
  /**
   * Waits until an element matches `selector` in the page the tab shows.
   *
   * @param forPage whether the step waits for the page itself (`wait_for`),
   *   not for an element to act on: then it waits for the document the tab
   *   was sent to, on Firefox as on Chrome (F235). A step that acts is never
   *   held, so that what the site sees does not change.
   * @throws `navigation_failed: …` at once where the tab shows the browser's
   *   own error page (F273), before the wait or during it, the timeout of an
   *   address the tab was sent to that did not answer in time, or the
   *   driver's own failure.
   */
  waitForSelector(selector: string, timeoutMs: number, forPage?: boolean): Promise<void>;
  /**
   * Fails where the flow's tab shows the browser's own error page now, in
   * place of the page a step before led to (F737). Waits for nothing. A host
   * that cannot tell leaves it out.
   *
   * @throws `navigation_failed: …` with the address the browser could not load.
   */
  failIfNotLoaded?(): Promise<void>;
  /**
   * What {@link FlowHost.failIfNotLoaded} would throw, asked once a step
   * failed: that page may be about to come, and is waited for then. `null`
   * where the tab shows a page of the site's.
   */
  notLoaded?(): Promise<string | null>;
  /**
   * Waits until the address matches a pattern (see `url-glob.ts`) and its document has loaded.
   *
   * @throws when it did not within the time; a {@link FlowStepError} is reported as it is.
   */
  waitForUrl(glob: string, timeoutMs: number): Promise<void>;
  waitForNetworkIdle(timeoutMs: number): Promise<void>;
  /**
   * Waits `ms`.
   *
   * @throws at once when the flow's tab closes meanwhile, by itself or with its browser (F624).
   */
  waitForTime(ms: number): Promise<void>;
  /** Notes which document the page shows, for {@link FlowHost.waitForNavigation}. */
  mark(): PageMark;
  /**
   * Waits for a navigation an action may have started since the mark was
   * taken, and for the page it led to; returns when none started within the
   * time. A page that answers no sooner is not waited for, and one that does
   * not finish loading no longer than the step's own time allows (F733).
   *
   * @param leftMs what is left of the step's time.
   * @returns whether the page was left: a new document arrived, or the address changed.
   */
  waitForNavigation(since: PageMark, timeoutMs: number, leftMs: number): Promise<boolean>;
  exists(selector: string): Promise<boolean>;
  /** The visible text of the page. */
  text(): Promise<string>;
  /** Where the wanted option of a select element is; `null` when the selector matches none. */
  selectState(selector: string, value: string): Promise<SelectState | null>;
  /**
   * The value the select has in place of the one just chosen, once it had a
   * moment to get that; `null` where it got it, whatever the page made of it
   * then, and where the page was left (F528).
   */
  otherChoice(selector: string, value: string): Promise<string | null>;
  /** Notes what has the keys, before a click that is to put them into a field. */
  noteKeys(): Promise<void>;
  /** Where the keys go after that click. */
  keysPlace(selector: string): Promise<KeysPlace>;
  /** Whether all that is in the field with the keys is selected, as far as the field says (F529). */
  allSelected(): Promise<boolean>;
  /** The key the browser's shortcuts are held with, as for all with an `a`: a Mac's is Command. */
  readonly shortcutKey: ShortcutKey;
  /** Whether the date's or time's field with the keys holds the text just typed (F544). */
  dateTaken(text: string): Promise<boolean>;
  /** Whether a window of a field's own takes the keys and lies over the page: Chrome's for a colour (F544). */
  pickerOpen(): Promise<boolean>;
  /** That the browser ended, in the words of {@link FlowHost.tabGone}; `null` while it runs (F541). */
  browserEnded(): Promise<string | null>;
  /** The same actions done by the driver: fast, and visible to a page as not a person's. */
  readonly driver: {
    click(selector: string, timeoutMs: number): Promise<void>;
    hover(selector: string, timeoutMs: number): Promise<void>;
    fill(selector: string, text: string, timeoutMs: number): Promise<void>;
    press(key: string): Promise<void>;
    select(selector: string, value: string, timeoutMs: number): Promise<void>;
    scroll(depth: number): Promise<void>;
  };
  extract(capture: CaptureOptions, timeoutMs: number): Promise<PageResult>;
  screenshot(options: ScreenshotOptions, timeoutMs: number): Promise<PageResult>;
  pdf(options: PdfOptions, timeoutMs: number): Promise<PageResult>;
  /**
   * Keeps the flow's page the one the persona's hand and keys reach (F184):
   * a tab the page opened, which a browser shows in front of it, is put
   * behind it again. It is looked at for a moment first, as a person looks
   * at a tab that comes in front (F280, F533).
   *
   * @param withinMs how long that look is waited for at most; without it, to its end.
   * @returns the milliseconds that look was waited for, and a message of the
   *   browser's took to close (F390); `null` when the look was not over, and
   *   the page is not in front yet.
   * @throws FlowStepError when a tab the page opened stays in front of it.
   */
  keepFront(withinMs?: number): Promise<number | null>;
  /**
   * Looks at what the page was given of mouse and keyboard, before a step
   * that uses them, where something of the browser's may lie over the tab
   * that nothing tells of (F413). `null` where nothing may, or the step uses
   * neither. A host that cannot tell leaves it out.
   *
   * @returns says after the step why its input did not reach the page, or
   *   `null` where it did or nobody can tell; asked with what the step threw, if it failed.
   */
  watchInput?(action: FlowAction): Promise<((thrown?: unknown) => Promise<string | null>) | null>;
  /**
   * Waits until the browser gives the page what the hand does, for a bounded
   * time, so that this wait lies before the flow asks to act and not after
   * (F388). A host whose browser drops no input leaves it out.
   */
  heeded?(): Promise<void>;
  /**
   * Waits until the open page shows something (F555): one whose stylesheet
   * is on its way is blank, and hears no key.
   *
   * @returns whether it does, before `withinMs` was over.
   */
  shows?(withinMs: number): Promise<boolean>;
  /**
   * Whether a `Tab` the driver just pressed took the focus out of the page,
   * into the browser's own buttons. A host that cannot tell leaves it out.
   */
  tabLeft?(): Promise<boolean>;
  /** The addresses of the tabs the flow's page opened since the last time this was asked (F184). */
  openedTabs(): string[];
  /**
   * Why the page did not arrive, when a step failed while the tab waited
   * for a new document that did not come in time: the timeout of the
   * address the tab was sent to, worded `timeout: …`. `null` when the tab
   * waits for nothing, or for a navigation begun after the step began, or
   * one whose document's time is not over yet: then the step failed on its
   * own (QA round four, flow-01; review of #112). Asks the page nothing. A
   * host that cannot tell leaves it out.
   *
   * @param stepBegan when the step that failed began, in milliseconds since the epoch.
   */
  unansweredNavigation?(stepBegan: number): string | null;
  /**
   * Why the flow's tab is there no more, once a step is over: `tab_closed: …`
   * where only the tab went (Firefox lets a page close it), or
   * `browser_ended: …` where the browser went with it (F336). `null` while
   * the tab is open. A host that cannot tell leaves it out.
   */
  tabGone?(): Promise<string | null>;
  /**
   * That the renderer of the flow's page crashed, once a step failed;
   * `null` where it did not. A host that cannot tell leaves it out.
   */
  crashed?(): string | null;
  /**
   * Hears how a step failed, in the words its event reports, before that
   * event is sent (the third review of #112): the host's last page names
   * the address such a timeout is of.
   */
  stepFailed?(error: string): void;
}

/**
 * The words of a step's failure that say the page did not arrive: a
 * navigation's own error codes, as a `goto` reports them.
 */
const NAVIGATION_FAILURE = /^(timeout|navigation_failed|proxy_failed|aborted): /;

/** A step failed; the message is what the step event reports. */
export class FlowStepError extends Error {
  override readonly name = 'FlowStepError';
}

/** How a flow ended. */
export interface FlowOutcome {
  /** Whether every step succeeded. */
  readonly ok: boolean;
  /** Whether it was stopped before a step because its caller went away (F175). */
  readonly stopped?: boolean;
  /** Milliseconds the persona dwelled on the pages a paced flow arrived on, together; 0 for a flow that is not paced. */
  readonly dwellMs: number;
}

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, Math.max(0, ms)));

/**
 * The steps that act on the page the tab shows, or say what it holds: none of
 * them does so on the browser's own error page (F737). A `goto`, a `back` and
 * a `wait_for` see to that themselves, and a capture reports it.
 */
const ON_THE_PAGE: ReadonlySet<FlowAction['action']> = new Set([
  'click',
  'hover',
  'type',
  'press',
  'scroll',
  'select',
  'assert',
]);

/**
 * Those of them that are done only by what the page is like at their end: that
 * page may have come after they began. A click or a key did its work by then.
 */
const OF_THE_PAGE: ReadonlySet<FlowAction['action']> = new Set(['scroll', 'assert']);

/** What either driver says of a read whose document went away under it, up to what a step adds to it. */
const DOCUMENT_WENT =
  /^.*(?:Execution context was destroyed|Cannot find context with specified id|Inspected target navigated or closed|No frame for given id found)[^;]*/;

/** What a step says in place of those words. */
const PAGE_WENT = 'the page went away, for another or a reload, while the step was under way';

/** What a failure says, in one line. */
const wordsOf = (thrown: unknown): string =>
  (thrown instanceof Error ? thrown.message : String(thrown)).split('\n')[0] ?? '';

/**
 * How long a step that outlived its budget is given to stop once told
 * to: typing stops at its next key and lets every key up (QA round
 * three, the timed-out `type`).
 */
const STOP_GRACE_MS = 1000;

/** How long before the end of its step the hand stops waiting for an element: its last look is a few answers of the page. */
const LAST_LOOK_MS = 250;

/** How long between two looks at where the keys go, in ms. */
const KEYS_LOOK_MS = 100;

/** How long the page has after a click to give the field its caret, in ms (F529). */
const CARET_LIMIT_MS = 2_000;

/**
 * Ends work that outlives its budget. The grace lets a step report its
 * own, better worded, timeout first. Once the budget is over the work's
 * signal is aborted, and the work is waited for until it stopped (for
 * `STOP_GRACE_MS` at most).
 *
 * The work runs with an input grant of its own (QA round four, input-01),
 * revoked when the step ends: at once when it finished, after the grace
 * when it ran out of time. From then on nothing it does reaches the
 * display, whatever it is doing: a press, a move, a button or a wheel
 * notch of it throws before it acts, and what it still held down is let
 * up. So a step whose budget ran out does nothing more once the flow has
 * moved on, in the flow's page or in the next request's tab (a `select`
 * pressed its arrows on into another key's page and submitted its form).
 */
async function withTimeout<T>(
  work: (signal: AbortSignal) => Promise<T>,
  ms: number,
  graceMs: number,
  what: string,
  log: EngineLog,
): Promise<T> {
  const stop = new AbortController();
  const grant = childGrant();
  const running = withInputGrant(grant, () => work(stop.signal));
  let timer: NodeJS.Timeout | undefined;
  const late = new Promise<'late'>((resolve) => {
    timer = setTimeout(() => {
      resolve('late');
    }, ms + graceMs);
  });
  try {
    try {
      const first = await Promise.race([running.then((value) => ({ value })), late]);
      if (first !== 'late') {
        return first.value;
      }
    } finally {
      clearTimeout(timer);
    }
    stop.abort();
    const stopped = await Promise.race([
      running.then(
        () => true,
        () => true,
      ),
      sleep(STOP_GRACE_MS).then(() => false),
    ]);
    if (!stopped) {
      // Work that does not watch the signal at every act (a hand still
      // reaching its element). Its grant is revoked below: whatever it
      // does from now on reaches no page.
      log.warn(
        { step: what, budget_ms: ms, grace_ms: STOP_GRACE_MS },
        'a step whose budget ran out had not stopped after the grace; its input is revoked and the flow goes on without it',
      );
    }
    throw new FlowStepError(`${what} did not finish within ${ms} ms`);
  } finally {
    await grant.revoke();
  }
}

/**
 * Waits until the flow may act.
 *
 * @throws FlowStepError when it was not let act within `ms`, or `stopping` was aborted first: nothing was sent, and nothing will be.
 */
async function permitted(
  ask: AskToAct,
  index: number,
  ms: number,
  stopping: AbortSignal,
): Promise<void> {
  const refused = () => new FlowStepError(`${NOT_PERMITTED}Kage did not let the flow act in time`);
  if (stopping.aborted) {
    // Not asked at all: an answer would count for a flow that does not go on.
    throw refused();
  }
  const over = new AbortController();
  let timer: NodeJS.Timeout | undefined;
  const late = new Promise<never>((_resolve, reject) => {
    // Said before the wait ends: an answer finds it waiting or given up, never both.
    const giveUp = () => {
      over.abort();
      reject(refused());
    };
    timer = setTimeout(giveUp, ms);
    stopping.addEventListener('abort', giveUp, { once: true });
  });
  try {
    await Promise.race([ask(index, over.signal), late]);
  } finally {
    clearTimeout(timer);
  }
}

/**
 * Waits until a selector matches, looking again every little while.
 *
 * @param forPage as {@link FlowHost.waitForSelector}.
 */
async function waitUntilExists(
  host: FlowHost,
  selector: string,
  timeoutMs: number,
  forPage = false,
): Promise<void> {
  try {
    await host.waitForSelector(selector, timeoutMs, forPage);
  } catch (thrown) {
    if (isNavigationFailure(thrown)) {
      throw thrown;
    }
    throw new FlowStepError(`no element matched ${selector} within ${timeoutMs} ms`);
  }
}

/**
 * Whether a wait failed because the page it waited on did not come: the
 * tab shows the browser's error page (F273), or the page it was sent to
 * did not answer in time (F235). Such a failure keeps its own words, which
 * name the address and which Kage books there.
 */
function isNavigationFailure(thrown: unknown): thrown is Error {
  return thrown instanceof Error && NAVIGATION_FAILURE.test(thrown.message);
}

/**
 * Runs a driver action that was given what is left of its step's time
 * (review of #96). When the driver runs out of it, its own words name that
 * left-over time (`Timeout 37ms exceeded`), which is no budget anybody
 * asked for: the step reports its own budget, as a step that outlives it
 * does (F255).
 */
async function inStepTime(what: string, timeout: number, act: () => Promise<void>): Promise<void> {
  try {
    await act();
  } catch (thrown) {
    // Both engines' drivers name their timeout `TimeoutError`.
    if (thrown instanceof Error && thrown.name === 'TimeoutError') {
      throw new FlowStepError(`${what} did not finish within ${timeout} ms`, { cause: thrown });
    }
    throw thrown;
  }
}

/** Shuts the window a field opened over the page, as a person does before they go on: its keys are no page's. */
async function shutPicker(host: FlowHost, human: Human): Promise<void> {
  // Once more where the first key only took back what was entered there.
  for (let nth = 0; nth < 2 && (await host.pickerOpen()); nth += 1) {
    await human.shutPicker();
  }
}

/**
 * Types a text into the field a click put the keys into. A person sees no
 * caret in a field that is only to be read, or beside one, and types nothing
 * there (F529): the page has a moment to give one, and the step fails where none comes.
 * What is in the field already is selected first, and the text takes its place.
 */
async function typeByHand(
  host: FlowHost,
  human: Human,
  selector: string,
  text: string,
  signal: AbortSignal,
  until: number,
): Promise<void> {
  const stopIfOver = () => {
    if (signal.aborted) {
      throw new FlowStepError('the budget of the step ran out before typing began');
    }
  };
  await host.noteKeys();
  await human.click(selector, until, true);
  // The click may have opened a tab, which the browser shows in
  // front: the keys are for the flow's page (F184).
  await host.keepFront();
  const caretBy = Math.min(until, performance.now() + CARET_LIMIT_MS);
  let place = await host.keysPlace(selector);
  while (!place.takes && !signal.aborted && performance.now() < caretBy) {
    await sleep(KEYS_LOOK_MS);
    place = await host.keysPlace(selector);
  }
  // The budget may have run out while the hand reached the field:
  // then nothing is typed, and the keymap is left alone.
  stopIfOver();
  if (!place.takes) {
    throw new FlowStepError(
      `${selector} takes no text${place.at === '' ? '' : `: <${place.at}> has the keys`}`,
    );
  }
  if (place.filled) {
    await selectOld(host, human, selector, stopIfOver);
  }
  if (place.filled && text === '') {
    await human.press('Backspace');
  } else {
    await human.type(text, { typos: host.typos, signal });
  }
  if (place.dated && !(await host.dateTaken(text))) {
    throw new FlowStepError(
      `${selector} does not hold the text after it was typed: the field takes a date or a time in the order of the persona's language`,
    );
  }
}

/**
 * A key or a combination for the persona's system. The driver takes
 * `ControlOrMeta` for the key of the system it runs on.
 */
function forSystem(key: string, shortcutKey: ShortcutKey): string {
  return shortcutKey === 'Meta' ? key.replace(/(^|\+)ControlOrMeta(?=\+|$)/g, '$1Meta') : key;
}

/**
 * Selects what is in the field that has the keys, for the next key to take
 * its place.
 *
 * @throws {FlowStepError} where the page does not let it be selected: a text would go in beside the old one.
 */
async function selectOld(
  host: FlowHost,
  human: Human,
  selector: string,
  stopIfOver: () => void,
): Promise<void> {
  await human.chord([host.shortcutKey], 'a');
  const by = performance.now() + CARET_LIMIT_MS;
  while (!(await host.allSelected())) {
    stopIfOver();
    if (performance.now() >= by) {
      throw new FlowStepError(
        `the page does not let the text that is in ${selector} already be selected`,
      );
    }
    await sleep(KEYS_LOOK_MS);
  }
  stopIfOver();
}

/**
 * Chooses an option of a select element the way a person without a mouse
 * on the list does: a click to open it, the arrow keys to the option,
 * `Enter`. To an option far down the list it types how the option begins
 * (F698, {@link wayTo}). In a list that is open on the page the option itself is clicked.
 * The step fails where the select has another option then (F528). The browser fires its own `input` and `change` events. It stops
 * before the next key once `signal` is aborted, the `Enter` included (QA
 * round four, input-01): a long list is many keys.
 *
 * @param until until when the element is waited for, as {@link Human.click} has it.
 * @param mayAct waits until the flow may act; asked once the option was found.
 */
async function selectByKeyboard(
  host: FlowHost,
  human: Human,
  selector: string,
  value: string,
  signal: AbortSignal,
  until: number,
  mayAct: () => Promise<void>,
): Promise<void> {
  const stopIfOver = () => {
    if (signal.aborted) {
      throw new FlowStepError('the budget of the step ran out before the option was reached');
    }
  };
  // A list may be filled while its select is disabled: it is read after.
  await human.shows(selector, until);
  const state = await host.selectState(selector, value);
  const asked = `option with the value ${JSON.stringify(value)}`;
  if (state === null) {
    throw new FlowStepError(`${selector} is not a select element`);
  }
  if (state.is === 'missing') {
    throw new FlowStepError(`${selector} has no ${asked}`);
  }
  if (state.is !== 'offered') {
    throw new FlowStepError(`the ${asked} of ${selector} is ${state.is}`);
  }
  await mayAct();
  stopIfOver();
  await shutPicker(host, human);
  if (state.open) {
    await human.click(state.option, until);
  } else {
    await human.click(selector, until);
    // The click may have opened a tab: the keys are for the flow's page (F184).
    await host.keepFront();
    const { keys, steps } = wayTo(state, (character) => human.types(character));
    for (let held = keys.length === 0; !held;) {
      held = true;
      let last: number | null = null;
      for (const key of keys) {
        stopIfOver();
        await human.press(key);
        const now = performance.now();
        // On a machine that stalls the list may have taken the keys for two words.
        held &&= last === null || now - last < SEARCH_GAP_MS;
        last = now;
      }
      if (!held) {
        await sleep(SEARCH_OVER_MS);
      }
    }
    for (let step = 0; step < Math.abs(steps); step += 1) {
      stopIfOver();
      await human.press(steps > 0 ? 'ArrowDown' : 'ArrowUp');
    }
    stopIfOver();
    await human.press('Enter');
  }
  const other = await host.otherChoice(selector, value);
  if (other !== null) {
    throw new FlowStepError(
      `${selector} did not take the ${asked}: it has ${JSON.stringify(other)}`,
    );
  }
}

/** What a step did besides succeeding. */
interface Performed {
  readonly capture: PageResult | null;
  /** Whether the step arrived on a page: it loaded one, or a navigation it started was seen. */
  readonly arrived: boolean;
}

const stayed: Performed = { capture: null, arrived: false };
const arrived: Performed = { capture: null, arrived: true };

/**
 * Does something that may leave the page, and waits for the page it led to.
 * The look at the page comes before the action: the next page may be there
 * before the action has returned.
 *
 * @param act says how much of the watch is over as it returns, in ms: a click that waited for a busy page (F739).
 */
async function leaving(
  host: FlowHost,
  watchMs: number,
  left: () => number,
  act: () => Promise<void> | Promise<number>,
): Promise<Performed> {
  const before = host.mark();
  const over = await act();
  const rest = typeof over === 'number' ? Math.max(0, watchMs - over) : watchMs;
  return { capture: null, arrived: await host.waitForNavigation(before, rest, left()) };
}

/**
 * Does one step.
 *
 * @param paced whether the flow paces itself: then a click or a key of the driver is watched for a navigation like a person's, because the dwell on the next page depends on it.
 * @param signal aborted once the step's budget is over: typing stops at its next key.
 * @param letAct waits until the flow may act, within what `left` says the step has. The steps that act (`click`, `type`, `press`, `select`) call it after all their waits, directly before their first input; what any visit does by itself (loading, going back, pointing, scrolling, reading) needs no leave (ADR 0026).
 */
async function perform(
  action: FlowAction,
  host: FlowHost,
  timeout: number,
  paced: boolean,
  signal: AbortSignal,
  letAct: (left: () => number, signal: AbortSignal) => Promise<void>,
): Promise<Performed> {
  const humanly = action.human ?? true;
  // What is left of the step's time: a driver action after the wait for its
  // element gets no more than that, so it ends with the step's budget and
  // never acts on the flow's page after the flow returned (review of #96).
  const until = Date.now() + timeout;
  const left = () => Math.max(1, until - Date.now());
  const mayAct = () => letAct(left, signal);
  // Until when the hand waits for its element, on the hand's own clock: one
  // that does not show yet, or that something lies over, gets the rest of
  // the step's time as one that is not there yet does (F526, F527), but for
  // what the hand needs to say why it did not press.
  const shownBy = performance.now() + timeout - LAST_LOOK_MS;
  switch (action.action) {
    case 'goto':
      await host.goto(action.url, timeout);
      return arrived;
    case 'click': {
      await waitUntilExists(host, action.selector, timeout);
      if (humanly) {
        const human = await host.human();
        await human.shows(action.selector, shownBy);
        await mayAct();
        await shutPicker(host, human);
        // A click may leave the page; the next step must not run into the old one.
        return leaving(host, NAVIGATION_WATCH_MS, left, () =>
          human.click(action.selector, shownBy, false, BUSY_PAGE_MS),
        );
      }
      await mayAct();
      const click = () =>
        inStepTime(action.action, timeout, () => host.driver.click(action.selector, left()));
      if (paced) {
        return leaving(host, NAVIGATION_WATCH_MS, left, click);
      }
      await click();
      return stayed;
    }
    case 'hover':
      await waitUntilExists(host, action.selector, timeout);
      if (humanly) {
        const human = await host.human();
        await shutPicker(host, human);
        await human.hover(action.selector, shownBy);
      } else {
        await inStepTime(action.action, timeout, () => host.driver.hover(action.selector, left()));
      }
      return stayed;
    case 'type':
      await waitUntilExists(host, action.selector, timeout);
      if (humanly) {
        const human = await host.human();
        await human.shows(action.selector, shownBy);
        await mayAct();
        await shutPicker(host, human);
        await typeByHand(host, human, action.selector, action.text, signal, shownBy);
      } else {
        await mayAct();
        await inStepTime(action.action, timeout, () =>
          host.driver.fill(action.selector, action.text, left()),
        );
      }
      return stayed;
    case 'press': {
      if ((await host.shows?.(timeout)) === false) {
        throw new FlowStepError(
          `the page showed nothing within ${timeout} ms, so ${action.key} was not pressed`,
        );
      }
      if (humanly) {
        const human = await host.human();
        await mayAct();
        return leaving(host, NAVIGATION_WATCH_MS, left, () => human.press(action.key));
      }
      await mayAct();
      const key = forSystem(action.key, host.shortcutKey);
      const press = async () => {
        await host.driver.press(key);
        if (movesFocus(key) && (await host.tabLeft?.()) === true) {
          // The driver's keys go to the page alone, which has not the focus: the hand's bring it back.
          await (await host.human()).backByTab(action.key.includes('Shift'));
          throw new FlowStepError(TAB_LEFT);
        }
      };
      if (paced) {
        return leaving(host, NAVIGATION_WATCH_MS, left, press);
      }
      await press();
      return stayed;
    }
    case 'scroll':
      if (humanly) {
        await (
          await host.human()
        ).scrollTo(action.depth, performance.now() + Math.max(0, timeout - SCROLL_RESERVE_MS));
      } else {
        await host.driver.scroll(action.depth);
      }
      return stayed;
    case 'select':
      await waitUntilExists(host, action.selector, timeout);
      if (humanly) {
        const human = await host.human();
        await selectByKeyboard(host, human, action.selector, action.value, signal, shownBy, mayAct);
      } else {
        await mayAct();
        await inStepTime(action.action, timeout, () =>
          host.driver.select(action.selector, action.value, left()),
        );
      }
      return stayed;
    case 'back': {
      if (humanly) {
        // The keyboard's way back, as the browser itself offers it. The
        // host watches what came of it as it does for the driver's (F38):
        // keys that led nowhere are a step that failed, not one that
        // stayed where it was.
        const human = await host.human();
        await host.back(timeout, (last) => human.goBack(host.shortcutKey, last));
      } else {
        await host.back(timeout);
      }
      return arrived;
    }
    case 'wait_for': {
      const conditions = [
        action.selector != null,
        action.url != null,
        action.network_idle === true,
        action.ms != null,
      ].filter(Boolean).length;
      if (conditions !== 1) {
        throw new FlowStepError('wait_for takes exactly one of selector, url, network_idle and ms');
      }
      if (action.selector != null) {
        await waitUntilExists(host, action.selector, timeout, true);
      } else if (action.url != null) {
        await host.waitForUrl(action.url, timeout).catch((thrown: unknown) => {
          throw thrown instanceof FlowStepError || isNavigationFailure(thrown)
            ? thrown
            : new FlowStepError(`the URL did not match ${action.url ?? ''} within ${timeout} ms`);
        });
      } else if (action.network_idle === true) {
        await host.waitForNetworkIdle(timeout).catch(() => {
          throw new FlowStepError(`the network was not idle within ${timeout} ms`);
        });
      } else {
        // A wait for a given time is done only when all of it was waited
        // (jobs-11): one the step's time, or what is left of the flow's
        // budget, cannot hold fails at once and says so, as a wait for a
        // selector or an address that does not come in time fails.
        const wanted = action.ms ?? 0;
        if (wanted > timeout) {
          throw new FlowStepError(
            `a wait of ${wanted} ms does not fit in the ${timeout} ms the step has`,
          );
        }
        await host.waitForTime(wanted);
      }
      return stayed;
    }
    case 'extract':
      return { capture: await host.extract(action.capture, timeout), arrived: false };
    case 'screenshot':
      return { capture: await host.screenshot(action.options, timeout), arrived: false };
    case 'pdf':
      return { capture: await host.pdf(action.options, timeout), arrived: false };
    case 'assert': {
      const conditions = [action.selector != null, action.text_contains != null].filter(
        Boolean,
      ).length;
      if (conditions !== 1) {
        throw new FlowStepError('assert takes exactly one of selector and text_contains');
      }
      if (action.selector != null) {
        if (!(await host.exists(action.selector))) {
          throw new FlowStepError(`no element matches ${action.selector}`);
        }
      } else if (!(await host.text()).includes(action.text_contains ?? '')) {
        throw new FlowStepError(
          `the page text does not contain ${JSON.stringify(action.text_contains)}`,
        );
      }
      return stayed;
    }
  }
}

/** The steps that only read a page or wait for it: a paced flow never delays them. */
const READING: ReadonlySet<FlowAction['action']> = new Set([
  'wait_for',
  'assert',
  'extract',
  'screenshot',
  'pdf',
]);

/**
 * The pace of a flow that asked for one (spec §10.5): a dwell on every page
 * it arrives on, a thinking time before an action on a page the persona is
 * already on. Every time comes from the stream of the flow's own persona
 * and seed, so the same flow replays.
 */
class Pacer {
  /** What the dwells came to. */
  dwelled = 0;
  /**
   * Whether the persona has just rested: at the start of a flow, and right
   * after a dwell. Whatever acts next then needs no thinking time.
   */
  private rested = true;

  /**
   * @param deadline when the budget of the flow ends, on the clock of `now`.
   */
  constructor(
    private readonly pace: FlowPace,
    private readonly host: FlowHost,
    private readonly now: () => number,
    private readonly deadline: number,
  ) {}

  /** Milliseconds a pause may still take: what is left of the flow's budget, less the reserve of the captures. */
  private room(): number {
    return Math.max(0, this.deadline - this.now() - CAPTURE_RESERVE_MS);
  }

  /** Rests, and says how long that took. */
  private async rest(human: Human, ms: number, wander: boolean): Promise<number> {
    const began = this.now();
    await human.dwell(ms, { wander });
    return this.now() - began;
  }

  /**
   * Before a step: the time a person takes before the next action. A step
   * that only reads waits for nobody.
   *
   * @returns the milliseconds it took; 0 when there was nothing to wait for.
   */
  async before(action: FlowAction): Promise<number> {
    if (this.rested || READING.has(action.action)) {
      return 0;
    }
    const human = await this.host.human();
    const pause = Math.min(human.drawThinking(), this.room());
    // A hand that is about to act does not wander off.
    return pause > 0 ? this.rest(human, pause, false) : 0;
  }

  /**
   * After a step that succeeded: the dwell on a page it arrived on.
   *
   * @returns the milliseconds it took; 0 for a step that arrived nowhere.
   */
  async after(performed: Performed): Promise<number> {
    this.rested = false;
    if (!performed.arrived) {
      return 0;
    }
    const human = await this.host.human();
    const wanted = human.drawPacedDwell({
      median: this.pace.dwell_ms ?? null,
      floor: this.pace.min_dwell_ms ?? 0,
    });
    // Never past the flow's budget, whatever the floor says.
    const dwell = Math.min(wanted, this.room());
    if (dwell <= 0) {
      return 0;
    }
    // The idle hand wanders unless the flow asked it to rest.
    const took = await this.rest(human, dwell, this.pace.wander ?? true);
    this.dwelled += dwell;
    this.rested = true;
    return took;
  }
}

/**
 * Runs the steps of a flow in order (spec §10.5) and reports each as it
 * finishes. The first step that fails ends the flow; so does the flow's
 * own budget, and so does `signal` once it is aborted (its caller went
 * away, F175): the step under way is finished, and no other begins.
 *
 * A flow with `behavior.pace` paces itself: its pauses belong to the step
 * they come before or after, count in that step's `duration_ms` and are
 * reported as its `paced_ms`. They are bounded by the flow's budget, not by
 * the step's, which is for the step's own work. Without `pace` nothing is
 * drawn and nothing waits.
 *
 * @param ask asked once, before the first input of the first step that acts (F388); absent: nobody has to be asked.
 */
export async function runFlow(
  request: FlowRequest,
  host: FlowHost,
  emit: (event: FlowEvent) => void,
  now: () => number = Date.now,
  signal?: AbortSignal,
  ask?: AskToAct,
): Promise<FlowOutcome> {
  const deadline = now() + (request.timeout_ms ?? DEFAULT_FLOW_TIMEOUT_MS);
  const pace = request.behavior?.pace ?? null;
  const pacer = pace === null ? null : new Pacer(pace, host, now, deadline);
  let mayAct = ask === undefined;
  for (const [index, action] of request.actions.entries()) {
    const letAct = async (left: () => number, stopping: AbortSignal) => {
      if (mayAct || ask === undefined) {
        return;
      }
      await host.heeded?.();
      // Nor does it wait for one that hung up.
      const over = signal === undefined ? stopping : AbortSignal.any([stopping, signal]);
      await permitted(ask, index, Math.min(PERMIT_WAIT_MS, left()), over);
      mayAct = true;
    };
    if (signal?.aborted === true) {
      // Nobody waits for the flow any more: nothing more is asked of any
      // site for it (F175).
      return { ok: false, dwellMs: pacer?.dwelled ?? 0, stopped: true };
    }
    const started = now();
    let left = deadline - started;
    let paced = 0;
    let looked = 0;
    let capture: PageResult | null = null;
    let error: string | null = null;
    // When the step itself began; a failure before it (the pace, the tab in
    // front) met no navigation of the step's.
    let stepBegan = Number.NEGATIVE_INFINITY;
    if (left <= 0) {
      error = 'the budget of the flow ran out before this step';
    } else {
      try {
        if (pacer !== null) {
          const thought = await pacer.before(action);
          paced += thought;
          left -= thought;
        }
        // Every step starts on the flow's page, never on a tab it opened (F184).
        const own = action.timeout_ms ?? DEFAULT_STEP_TIMEOUT_MS;
        if (!READING.has(action.action)) {
          // A look at an empty tab takes of the step's time and the flow's (F280).
          const within = Math.min(own, Math.max(0, left));
          const waited = await host.keepFront(within);
          if (waited === null) {
            throw new FlowStepError(
              `a tab or a window the page opened, or a message of the browser's, was still in front of the flow's page after the ${within} ms the step had`,
            );
          }
          looked = waited;
          left -= waited;
        }
        const asked = Date.now();
        const lost = (await host.watchInput?.(action)) ?? (() => Promise.resolve(null));
        // A host that watches no input took none of the step's time for it.
        const took = host.watchInput === undefined ? 0 : Date.now() - asked;
        left -= took;
        const timeout = Math.max(0, Math.min(own - looked - took, left));
        // The wall clock, not the flow's `now`: the host compares it with
        // when the browser asked for a navigation.
        stepBegan = Date.now();
        // Human steps take the time a person takes; the step's budget still ends them.
        const performed = await withTimeout(
          async (stopping) => {
            if (ON_THE_PAGE.has(action.action)) {
              await host.failIfNotLoaded?.();
            }
            const done = await perform(action, host, timeout, pacer !== null, stopping, letAct);
            if (OF_THE_PAGE.has(action.action)) {
              await host.failIfNotLoaded?.();
            }
            return done;
          },
          timeout,
          250,
          action.action,
          host.log,
        ).catch(async (thrown: unknown) => {
          const why = await lost(thrown);
          throw why === null
            ? thrown
            : new FlowStepError(`${wordsOf(thrown)}; ${why}`, { cause: thrown });
        });
        // The display takes keys whether or not a browser is there to hear them (F541).
        const keys = action.action === 'type' || action.action === 'press';
        const why = (await lost()) ?? (keys ? await host.browserEnded() : null);
        if (why !== null) {
          throw new FlowStepError(why);
        }
        capture = performed.capture;
        // A tab the step opened goes behind the flow's page before the
        // persona dwells there (F184). A look at an empty one is waited for
        // in what is left of the step's time, and else before the next step
        // that acts: this one did its work.
        const settle = async () => {
          await host.keepFront(
            READING.has(action.action) ? 0 : Math.max(0, timeout - (Date.now() - stepBegan)),
          );
          if (pacer !== null) {
            paced += await pacer.after(performed);
          }
        };
        // Nor does one fail that did it as its tab went, by a click that
        // closes it say: there is no page to go back to (F632). A text typed
        // by hand is no such step, for nobody knows how much of it was heard.
        const byHand = action.action === 'type' && (action.human ?? true);
        const went = async () => !byHand && ((await host.tabGone?.()) ?? null) !== null;
        if (!(await went())) {
          await settle().catch(async (thrown: unknown) => {
            if (!(await went())) {
              throw thrown;
            }
          });
        }
      } catch (thrown) {
        error = wordsOf(thrown);
        // One that was not let act failed by that alone, whatever the page does.
        if (!NAVIGATION_FAILURE.test(error) && !error.startsWith(NOT_PERMITTED)) {
          error = error.replace(DOCUMENT_WENT, PAGE_WENT);
          // A step that failed while the tab waited for a page that never
          // came (a click sent it there, and the step after it waited for an
          // address or an element of that page) failed because the page did
          // not arrive: that is the timeout of where the tab was sent, which
          // Kage books there, not the script's failure (QA round four, flow-01).
          // Only a navigation under way when the step began, whose document's
          // time was over (review of #112).
          const unanswered = host.unansweredNavigation?.(stepBegan) ?? null;
          // Else, whatever the step waited for, it failed by the page that
          // went away under it: "no element matched within 30000 ms" is not
          // true of a wait that ended at once (F336).
          error =
            unanswered === null ? (host.crashed?.() ?? error) : `${unanswered}; the step: ${error}`;
          // Nor is it true of one under which the browser's own error page came (F737).
          if (unanswered === null && ON_THE_PAGE.has(action.action)) {
            error = (await host.notLoaded?.()) ?? error;
          }
        }
        error = (await host.tabGone?.()) ?? error;
        if (looked > 0) {
          error = `${error} (${Math.round(looked)} ms of the step's time passed at a tab or a window the page had opened, or at a message of the browser's)`;
        }
      }
    }
    if (error !== null) {
      host.stepFailed?.(error);
    }
    emit({
      type: 'step',
      index,
      action: action.action,
      ok: error === null,
      duration_ms: Math.max(0, Math.round(now() - started)),
      paced_ms: pacer === null ? null : Math.max(0, Math.round(paced)),
      error,
      capture,
      opened_tabs: host.openedTabs(),
    });
    if (error !== null) {
      return { ok: false, dwellMs: pacer?.dwelled ?? 0 };
    }
  }
  return { ok: true, dwellMs: pacer?.dwelled ?? 0 };
}
