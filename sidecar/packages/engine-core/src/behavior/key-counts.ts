import type { HeardKeys, Hearing, KeyEar } from './device.js';

/** How long a document is asked: one that answers does so within a few milliseconds. */
const ASK_LIMIT_MS = 1_000;

/** A document of the open page, asked in the driver's own world. */
export interface AskedDocument {
  evaluate<T>(expression: string): Promise<T>;
}

/** The name in that world. */
export const NAME = 'kageKeys';

/**
 * Where the keys go: the element with the focus, inside open shadow roots and
 * the frames this document may look into, and the window it is in. `below`
 * where that is a frame it may not look into.
 */
export const PLACE = `(() => {
  let win = window;
  let at = document.activeElement;
  for (;;) {
    if (at?.shadowRoot?.activeElement) {
      at = at.shadowRoot.activeElement;
    } else if (['iframe', 'frame', 'object', 'embed'].includes(at?.localName)) {
      const inner = at.contentDocument ?? null;
      if (inner === null || inner.defaultView === null) {
        return { win, at, below: true };
      }
      win = inner.defaultView;
      at = inner.activeElement;
    } else {
      return { win, at, below: false };
    }
  }
})`;

/**
 * What is in an element and where the next letter goes in it: `from` and
 * `to` hold what is selected, `null` where the element does not say (an
 * address's and a number's field). `null` for one that is no field.
 */
export const STATE = `((win, at) => {
  const plain = (text) => text.replaceAll('\\u00a0', ' ');
  if (['input', 'textarea'].includes(at?.localName)) {
    return { text: plain(at.value), from: at.selectionStart, to: at.selectionEnd };
  }
  if (at?.isContentEditable !== true) {
    return null;
  }
  const chosen = win.getSelection();
  const text = plain(at.textContent);
  if (!chosen || chosen.rangeCount === 0 || !at.contains(chosen.anchorNode)) {
    return { text, from: null, to: null };
  }
  const range = chosen.getRangeAt(0);
  const before = win.document.createRange();
  before.setStart(at, 0);
  before.setEnd(range.startContainer, range.startOffset);
  const from = before.toString().length;
  return { text, from, to: from + range.toString().length };
})`;

/** Whether a sign in the field is the letter of a key, with the accent before it where one was. */
export const SHOWS = `(({ key, accent }, sign) => {
  if (!accent || key === null) {
    return key === sign;
  }
  const parts = Array.from(sign.normalize('NFD'));
  return key === ' ' ? /[\\^\`\\u00b4\\u00a8~]/.test(sign) : parts.length > 1 && parts[0] === key;
})`;

/**
 * Notes where the keys go from now on, and how many the browser has counted
 * there so far. `field`: this document has the element; `list` for a
 * `select`, whose open list takes keys that no page hears of; `below` where
 * they go to a frame that has to be asked itself; `none` for a frame that has
 * not the focus.
 */
const beginOf = (turn: string, frame: boolean) => `((turn, frame) => {
  const { win, at, below } = ${PLACE}();
  const counts = win.performance.eventCounts;
  if (below || counts === undefined || (frame && !win.document.hasFocus())) {
    delete window.${NAME};
    return below ? 'below' : 'none';
  }
  window.${NAME} = {
    turn,
    win,
    document: win.document,
    field: at,
    was: ${STATE}(win, at),
    downs: counts.get('keydown'),
    presses: counts.get('keypress'),
    inputs: counts.get('input'),
  };
  return at?.localName === 'select' ? 'list' : 'field';
})(${JSON.stringify(turn)}, ${JSON.stringify(frame)})`;

/**
 * What came of the keys sent, where a browser loses a key as a whole. The numbers say how many the page was given,
 * and what is in the field which: with some missing, the ones before them
 * have to be there. Only a number and yes or no leave the page: a text can be
 * a secret.
 */
const heardOf = (turn: string, keys: readonly (string | null)[]) => `((turn, keys) => {
  const begun = window.${NAME};
  const there = () => {
    try {
      return begun.win.document === begun.document;
    } catch {
      return false;
    }
  };
  if (begun === undefined || !there()) {
    return { is: 'gone' };
  }
  const { win, field, was } = begun;
  const counts = win.performance.eventCounts;
  const count = counts.get('keydown') - begun.downs;
  const inputs = counts.get('input') - begun.inputs;
  if (begun.turn !== turn || count > keys.length) {
    return { is: 'unknown' };
  }
  const short = count < keys.length;
  const moved = ${PLACE}().at !== field || !win.document.hasFocus();
  const now = ${STATE}(win, field);
  const heard = { is: 'heard', count, moved, changed: false };
  if (was === null || now === null) {
    // Nothing shows which of the keys these were.
    return short && count > 0 && !moved ? { is: 'unknown' } : { ...heard, changed: was !== now };
  }

  // The letters these keys give, \`accent\` for one with the accent before it, and
  // how often they put something in or take it out.
  const letters = [];
  let edits = 0;
  let accent = false;
  for (const key of keys.slice(0, count)) {
    if (key === 'Dead') {
      accent = true;
    } else if (key === 'Backspace' || key === 'Enter') {
      edits += 1;
      accent = false;
      if (key === 'Backspace') {
        letters.pop();
      }
    } else if (key === null || Array.from(key).length === 1) {
      edits += 1;
      letters.push({ key, accent });
      accent = false;
    }
  }
  const shows = ${SHOWS};

  // What is in the field in the place of what was selected as the text began.
  const from = was.from ?? was.text.length;
  const head = was.text.slice(0, from);
  const tail = was.text.slice(was.to ?? from);
  const end = now.text.length - tail.length;
  const holds = end >= from && now.text.startsWith(head) && now.text.endsWith(tail);
  const signs = holds ? Array.from(now.text.slice(from, end)) : [];
  // The letters in their order, with what the page puts between them: \`rest\`
  // holds what stands behind the last one.
  let found = 0;
  let rest = [];
  for (const sign of signs) {
    if (found < letters.length && shows(letters[found], sign)) {
      found += 1;
      rest = [];
    } else {
      rest.push(sign);
    }
  }
  // Behind the last letter nothing is to stand: a letter that went in twice, or
  // what the page adds as it loses the focus.
  const whole = holds && found === letters.length && rest.length === 0;
  // The next letter would go behind them.
  const follows = now.from === end && now.to === end;
  if (short) {
    const sure = whole && inputs <= edits;
    return count > 0 && !moved && !sure ? { is: 'unknown' } : { ...heard, changed: !sure || !follows };
  }
  // A page may refuse letters, or write them its own way: as many are there as went in.
  return { ...heard, changed: !follows || !(whole || (holds && signs.length === inputs)) };
})(${JSON.stringify(turn)}, ${JSON.stringify(keys)})`;

/**
 * What says, in the document that has the field, what came of the keys sent
 * in a turn: a {@link HeardKeys}. `sure` as in {@link Hearing.heard}.
 */
export type KeyJudge = (turn: string, keys: readonly (string | null)[], sure: number) => string;

/** Notes what is in the field, or says whether that changed since. */
const slipOf = (turn: string, asks: boolean) => `((turn, asks) => {
  const begun = window.${NAME};
  if (begun?.turn !== turn) return true;
  const now = ${STATE}(begun.win, begun.field);
  const was = begun.slip;
  if (!asks) begun.slip = now;
  return !asks || !was || !now || now.text !== was.text || now.from !== was.from;
})(${JSON.stringify(turn)}, ${JSON.stringify(asks)})`;

/** Forgets what was noted for this typing. */
const endOf = (turn: string) => `((turn) => {
  if (window.${NAME}?.turn === turn) {
    delete window.${NAME};
  }
})(${JSON.stringify(turn)})`;

/** The answer of `asked`, or `undefined` where none came in time or it failed. */
async function inTime<T>(asked: Promise<T>): Promise<T | undefined> {
  let timer: NodeJS.Timeout | undefined;
  const late = new Promise<undefined>((resolve) => {
    timer = setTimeout(() => {
      resolve(undefined);
    }, ASK_LIMIT_MS);
  });
  try {
    return await Promise.race([asked.catch((): undefined => undefined), late]);
  } finally {
    clearTimeout(timer);
  }
}

/**
 * Says which keys the open page was given, from the browser's own count of
 * each document's events and from what is in the field. Something is noted in
 * a document only while a text is typed there, in the driver's own world.
 */
export class KeyCounts implements KeyEar {
  private turns = 0;

  readonly toldWithinMs?: number;
  private readonly judge: KeyJudge;

  /**
   * @param documents the documents of the open page, its own first; without its frames, nobody can
   *   tell of a field in one that its page may not look into.
   * @param browser how it loses keys, if not as a whole, and {@link KeyEar.toldWithinMs}.
   */
  constructor(
    private readonly documents: () => readonly AskedDocument[],
    browser: { readonly judge?: KeyJudge; readonly toldWithinMs?: number } = {},
  ) {
    this.judge = browser.judge ?? heardOf;
    if (browser.toldWithinMs !== undefined) {
      this.toldWithinMs = browser.toldWithinMs;
    }
  }

  async begin(): Promise<Hearing> {
    this.turns += 1;
    const turn = String(this.turns);
    const asked: AskedDocument[] = [];
    const begin = async (document: AskedDocument, frame: boolean) => {
      asked.push(document);
      return { document, at: await inTime(document.evaluate<string>(beginOf(turn, frame))) };
    };
    const [own, ...frames] = this.documents();
    let found = own === undefined ? [] : [await begin(own, false)];
    if (found[0]?.at === 'below') {
      found = await Promise.all(frames.map((frame) => begin(frame, true)));
    }
    const at = found.filter((one) => one.at === 'field' || one.at === 'list');
    // The focus is in one document: with two that say so, or none, nobody can tell.
    const one = at.length === 1 ? at[0] : undefined;
    return {
      heard: async (keys, sure = 0) => {
        if (one === undefined) {
          return { is: 'unknown' };
        }
        if (one.at === 'list') {
          return { is: 'list' };
        }
        const said = one.document.evaluate<HeardKeys>(this.judge(turn, keys, sure));
        return (await inTime(said)) ?? { is: 'unknown' };
      },
      slip: async () => {
        if (one?.at !== 'field') {
          return () => Promise.resolve(true);
        }
        const ask = (asks: boolean) => inTime(one.document.evaluate<boolean>(slipOf(turn, asks)));
        await ask(false);
        return async () => (await ask(true)) !== false;
      },
      end: () => {
        for (const document of asked) {
          void inTime(document.evaluate(endOf(turn)));
        }
      },
    };
  }
}
