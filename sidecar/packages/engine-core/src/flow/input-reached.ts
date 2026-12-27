import type { FlowAction } from '@kage/contract';

import { ASSUMED_NOTCH_PX, BehaviorError, PLACE } from '../behavior/index.js';

/**
 * Whether a step's input reached the page (F413). Chrome asks over the page
 * whether to open an app (`tel:`, `zoommtg:`), and while it asks no click,
 * no key and no wheel reaches the page. That question is no window of the
 * display's and the driver tells nothing of it, but Chrome counts the events
 * it gives each document (`performance.eventCounts`), and a page knows what
 * the pointer is over and how far it is scrolled.
 */

/** What a page says of the input it was given, its same-site frames included. */
export interface InputSeen {
  /** When the document began: no two share that. */
  readonly born: number;
  /** The same of each same-site frame, and how many others there are: a frame takes its counts with it. */
  readonly frames: string;
  /** The `pointerdown` so far: a disabled button gives it, and no `mousedown`. */
  readonly presses: number;
  readonly downs: number;
  readonly ups: number;
  readonly overs: number;
  /** Whether the pointer is over the step's element, or over what covers it; `null` where the page has none. */
  readonly onTarget: boolean | null;
  /** Whether the pointer is over another site's frame, which counts for itself. */
  readonly overOther: boolean;
  /** Where such a frame is and how it shows, if it is the step's element or covers it; empty for none. */
  readonly otherAt: string;
  /** Whether the keys go to that kind of frame, or to a field whose open list or calendar takes them. */
  readonly keysElsewhere: boolean;
  readonly y: number;
  /** How far the page can be scrolled; 0 for one that lets nobody, or goes back to where it snaps. */
  readonly end: number;
  /** Whether the pointer is over a frame or a part of the page that takes the wheel for itself, or may (a map). */
  readonly wheelElsewhere: boolean;
}

/** Reads an {@link InputSeen}: `selector` is the step's element. Only reads, and names nothing of the page. */
export const inputSeenExpression = (selector: string | null): string => `((selector) => {
  const windows = [];
  let others = 0;
  const walk = (win) => {
    try {
      if (!win.document) return;
    } catch {
      others += 1;
      return;
    }
    windows.push(win);
    for (let nth = 0; nth < win.length; nth += 1) walk(win[nth]);
  };
  walk(window);
  const count = (type) => windows.reduce((all, win) => all + (win.performance.eventCounts.get(type) ?? 0), 0);
  // On a page without a doctype a ':hover' that stands alone is of links only (F684).
  const hovered = ':is(:hover)';
  const under = [];
  for (const win of windows) {
    for (let root = win.document; root; ) {
      const over = Array.from(root.querySelectorAll(hovered));
      under.push(...over);
      root = over.at(-1)?.shadowRoot ?? null;
    }
  }
  const frame = (at) => ['iframe', 'frame', 'object', 'embed'].includes(at.localName);
  const styleOf = (at) => at.ownerDocument.defaultView.getComputedStyle(at);
  const flows = (at) => (at ? styleOf(at).overflowY : 'visible');
  const top = document.documentElement;
  const page = flows(top) === 'visible' ? flows(document.body) : flows(top);
  const fixed = page === 'hidden' || page === 'clip' || styleOf(top).scrollSnapType !== 'none';
  const scrolls = (at) => at.scrollHeight > at.clientHeight && /auto|scroll/.test(flows(at));
  const target = selector === null ? null : document.querySelector(selector);
  const box = target?.getBoundingClientRect();
  const hit = box && document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2);
  const sealed = (at) => frame(at) && (at.contentDocument ?? null) === null;
  const other = [target, hit].find((at) => at && sealed(at));
  const placed = other?.getBoundingClientRect();
  const { at, below } = ${PLACE}();
  const lists = ['date', 'month', 'week', 'time', 'datetime-local', 'color'];
  return {
    born: performance.timeOrigin,
    frames: [...windows.map((win) => win.performance.timeOrigin), others].join(' '),
    presses: count('pointerdown'),
    downs: count('keydown'),
    ups: count('keyup'),
    overs: count('mouseover'),
    onTarget: target ? target.matches(hovered) || hit?.matches(hovered) === true : null,
    overOther: under.some(sealed),
    otherAt: other ? [placed.x, placed.y, placed.width, placed.height, styleOf(other).visibility, styleOf(other).opacity].join(' ') : '',
    keysElsewhere: below || at?.localName === 'select' || (at?.localName === 'input' && (lists.includes(at.type) || at.list !== null)),
    y: Math.round(scrollY),
    end: fixed ? 0 : Math.max(0, (document.scrollingElement || top).scrollHeight - innerHeight),
    wheelElsewhere: under.some((at) => frame(at) || (at !== top && at !== document.body && (scrolls(at) || at.localName === 'canvas' || styleOf(at).touchAction === 'none'))),
  };
})(${JSON.stringify(selector)})`;

/** Whether the step gives the page input: the driver fills a field and chooses an option without any. */
export function givesInput(action: FlowAction): boolean {
  switch (action.action) {
    case 'click':
    case 'hover':
    case 'press':
    case 'scroll':
      return true;
    case 'type':
    case 'select':
    case 'back':
      return action.human ?? true;
    default:
      return false;
  }
}

/**
 * Whether nothing of a step's input reached the page. `false` wherever that
 * cannot be told: such a step is judged as it is without this.
 *
 * @param thrown what the step failed with, if it did: only a failure that lost input explains is asked about.
 */
export function inputLost(
  action: FlowAction,
  before: InputSeen,
  after: InputSeen,
  thrown?: unknown,
): boolean {
  if (after.born !== before.born || after.frames !== before.frames) {
    return false;
  }
  // A key may take the focus out of the frame it went to.
  const keysLost = after.downs === before.downs && !before.keysElsewhere && !after.keysElsewhere;
  // A shorter way than a notch of the wheel is not gone.
  const wheelLost = (way: number) =>
    after.y === before.y && !after.wheelElsewhere && way > ASSUMED_NOTCH_PX;
  if (action.action === 'back') {
    return thrown !== undefined && keysLost;
  }
  if (thrown !== undefined) {
    // The hand turned the wheel to the element, and the page did not move.
    return (
      thrown instanceof BehaviorError &&
      thrown.reason === 'element_not_reachable' &&
      wheelLost(after.end - before.y)
    );
  }
  switch (action.action) {
    case 'click':
    case 'type':
    case 'select':
      // Its click: the keys after it may go to a list, which no page hears of.
      // What the pointer was over when the question came, the page goes on believing.
      // A frame that is elsewhere now, or shows no more, may be so for the press it took.
      return (
        after.presses === before.presses &&
        !(after.overOther && after.onTarget !== false) &&
        after.otherAt === before.otherAt
      );
    case 'hover':
      return after.onTarget === false && after.overs === before.overs;
    case 'press':
      // Escape closes the question as it goes down: the page hears it come up only.
      return keysLost && !(action.key === 'Escape' && after.ups !== before.ups);
    case 'scroll':
      // Up or down, the hand as the driver.
      return wheelLost(Math.abs(after.end * action.depth - before.y));
    default:
      return false;
  }
}

/** What a step says whose input was lost. */
export const INPUT_LOST =
  "the page got none of this step's input: the browser may be asking in front of it whether to open an app; that question stays in this tab, also after a goto, and a new flow gets a tab of its own";
