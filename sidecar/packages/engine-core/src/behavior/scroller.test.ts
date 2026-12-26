import vm from 'node:vm';

import { describe, expect, it } from 'vitest';

import { READ_WORDS } from './scroller.js';

interface Style {
  readonly display?: string;
  readonly position?: string;
  readonly overflowX?: string;
  readonly overflowY?: string;
}

/** Left, top, width and height in the window. */
type Place = readonly [number, number, number, number];

/** An element, as far as the read looks at one, and the words that are in it. */
class Part {
  parentElement: Part | null = null;
  assignedSlot: Part | null = null;
  scrollHeight: number;

  constructor(
    private readonly place: Place,
    readonly style: Style = {},
    readonly within: readonly (Part | string)[] = [],
    readonly host: Part | null = null,
  ) {
    this.scrollHeight = place[3];
    for (const part of within) {
      if (typeof part !== 'string') {
        part.parentElement = this;
      }
    }
  }

  getRootNode = () => ({ host: this.host });

  getBoundingClientRect = () => {
    const [left, top, width, height] = this.place;
    return { left, top, width, height, right: left + width, bottom: top + height };
  };

  /** The text nodes in it, in order. */
  texts(): object[] {
    return this.within.flatMap((part) =>
      typeof part === 'string'
        ? [{ nodeValue: part, parentElement: this, assignedSlot: this.slot }]
        : part.texts(),
    );
  }

  /** Where the text of a host shows. */
  slot: Part | null = null;
}

const WINDOW = { innerWidth: 1000, innerHeight: 800 };
const SCROLLS: Style = { overflowX: 'auto', overflowY: 'auto' };
const HIDDEN: Style = { overflowX: 'hidden', overflowY: 'hidden' };
const TEN = 'one two three four five six seven eight nine ten';

/** The words a person sees of a page with these parts. */
function wordsOf(parts: readonly Part[], body: Style = {}, html: Style = {}): number {
  const main = new Part([0, 0, 1000, 4000], body, parts);
  const root = new Part([0, 0, 1000, 4000], html, [main]);
  const texts = main.texts();
  let at = -1;
  return Number(
    vm.runInNewContext(READ_WORDS, {
      ...WINDOW,
      NodeFilter: { SHOW_TEXT: 4 },
      getComputedStyle: (part: Part) => ({
        display: 'block',
        position: 'static',
        overflowX: 'visible',
        overflowY: 'visible',
        ...part.style,
      }),
      document: {
        documentElement: root,
        body: main,
        createTreeWalker: () => ({
          nextNode: () => ++at < texts.length,
          get currentNode() {
            return texts[at];
          },
        }),
      },
    }),
  );
}

/** Lines of ten words, 40 px each, from `top` on. */
const lines = (count: number, top: number, left = 0) =>
  Array.from({ length: count }, (_, nth) => new Part([left, top + nth * 40, 300, 40], {}, [TEN]));

describe('the words a person sees (F630)', () => {
  it('are those in the window, a line at its edge by the part that shows', () => {
    expect(wordsOf(lines(60, 0))).toBe(200);
    expect(wordsOf(lines(60, -20))).toBe(200);
    expect(wordsOf(lines(60, 780))).toBe(5);
    expect(wordsOf([])).toBe(0);
  });

  it('are of a list only those it shows, wherever it is scrolled to', () => {
    // Ten lines show; those above and below them lie in the window as well.
    for (const style of [SCROLLS, HIDDEN]) {
      for (const from of [200, -200, -1800]) {
        expect(wordsOf([new Part([0, 200, 300, 400], style, lines(60, from))])).toBe(100);
      }
    }
    // Two lists that hang over the edges of the window, and a list in a list.
    expect(
      wordsOf([
        new Part([0, -200, 300, 400], SCROLLS, lines(60, -200)),
        new Part([0, 600, 300, 400], SCROLLS, lines(60, 600)),
      ]),
    ).toBe(100);
    const inner = new Part([0, 300, 300, 400], SCROLLS, lines(60, 300));
    expect(wordsOf([new Part([0, 0, 300, 500], SCROLLS, [inner])])).toBe(50);
  });

  it('are none of what a box or the window cuts off at the side', () => {
    const row = new Part([0, 0, 600, 40], SCROLLS, [...lines(1, 0), ...lines(1, 0, 650)]);
    expect(wordsOf([row, ...lines(1, 40, -9000)])).toBe(10);
  });

  it('are a share of a text that goes on below the edge of its own box', () => {
    const text = new Part([0, 0, 300, 400], SCROLLS, [
      Array.from({ length: 10 }, () => TEN).join(' '),
    ]);
    text.scrollHeight = 4000;
    expect(wordsOf([text])).toBe(10);
  });

  it('are all there where the box around them does not cut them off', () => {
    const low = (style: Style) => new Part([0, 600, 300, 40], style, [TEN]);
    const list = (style: Style, part: Part) =>
      new Part([0, 0, 300, 100], { ...SCROLLS, ...style }, [part]);
    expect(wordsOf([list({}, low({}))])).toBe(0);
    // A window of the page's in a list, and what is placed by something around the list.
    expect(wordsOf([list({}, low({ position: 'fixed' }))])).toBe(10);
    expect(wordsOf([list({}, low({ position: 'absolute' }))])).toBe(10);
    expect(wordsOf([list({ position: 'relative' }, low({ position: 'absolute' }))])).toBe(0);
    // An element of a line has no edges of its own.
    expect(wordsOf([list({ display: 'inline' }, low({}))])).toBe(10);
  });

  it('are the window’s where the page itself has the edges, and the body’s where that has them', () => {
    const page = [new Part([0, 0, 300, 100], {}, lines(60, 0))];
    expect(wordsOf(page, HIDDEN)).toBe(200);
    expect(wordsOf(page, {}, HIDDEN)).toBe(200);
  });

  it('are cut off by a box of the element they show in', () => {
    const host = new Part([0, 0, 300, 400], {}, [TEN]);
    const slot = new Part([0, 0, 300, 400], {}, []);
    const box = new Part([0, 0, 300, 100], SCROLLS, [slot], host);
    host.slot = slot;
    expect(box.within).toEqual([slot]);
    // A quarter of ten words, rounded.
    expect(wordsOf([host])).toBe(3);
  });
});
