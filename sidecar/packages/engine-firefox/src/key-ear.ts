import type { Hearing, HeardKeys, KeyEar } from '@kage/engine-core';

/** How long a document is asked: one that answers does so within a few milliseconds. */
const EAR_LIMIT_MS = 1_000;

/** A document of the open page, asked in the driver's own world, which no page sees. */
interface Listened {
  evaluate<T>(expression: string): Promise<T>;
}

/** The name in the driver's own world. */
const NAME = 'kageKeys';

/**
 * Hears which keys the open page was given (F282). It is in every document
 * before the page's own scripts, so that no listener of theirs comes before
 * it. It notes keys only for the text it was last asked to, keeps them where
 * it heard them, and says how many of those it is told of came: never which.
 */
export const EAR_SCRIPT = `(() => {
  if (window.${NAME} !== undefined) {
    return;
  }
  const id = crypto.getRandomValues(new Uint32Array(4)).join('-');
  const ear = (window.${NAME} = { id, turn: '', heard: null, calls: 0, call: 'k' + id });
  // left: of the element the keys go to, as the page lost the focus, null while it has it.
  // owed: a key came whose letter has not gone in yet.
  ear.begin = (turn, field) => {
    Object.assign(ear, { turn, field, heard: [], left: null, owed: false, strayed: false, changed: false });
  };
  ear.end = () => {
    Object.assign(ear, { turn: '', field: null, heard: null, left: null });
  };
  // The element with the focus, inside shadow roots too.
  ear.active = () => {
    let at = document.activeElement;
    while (at?.shadowRoot?.activeElement) {
      at = at.shadowRoot.activeElement;
    }
    return at;
  };
  // How much is in it, and where the next letter goes. A number's and an
  // address's field say nothing of the latter: nobody can tell ('?').
  ear.state = () => {
    const { field } = ear;
    if (typeof field?.value === 'string') {
      const { selectionStart: from, selectionEnd: to } = field;
      return [field.value.length, typeof from === 'number' ? from + ' ' + to : '?'].join(' ');
    }
    if (field?.isContentEditable === true) {
      const at = getSelection();
      return [field.textContent.length, at?.isCollapsed, at?.anchorOffset].join(' ');
    }
    return '';
  };
  ear.differs = () =>
    ear.left !== null && (ear.left.endsWith('?') || ear.left !== ear.state());
  ear.key = (event) => {
    if (event.isTrusted && !event.repeat && ear.heard !== null) {
      ear.heard.push(event.key);
      ear.owed ||= Array.from(event.key).length === 1 || ['Enter', 'Backspace'].includes(event.key);
      ear.strayed ||= ear.active() !== ear.field;
      ear.changed ||= ear.differs();
      ear.left = null;
    }
  };
  ear.blur = (event) => {
    if (event.isTrusted && ear.heard !== null) {
      ear.left ??= ear.state();
    }
  };
  // The focus can go between a key and its letter, which still goes in: the
  // field is looked at right before, and noted anew right after. What the
  // page puts in itself (execCommand) is told as input too: no key owes it.
  ear.before = (event) => {
    if (event.isTrusted && ear.heard !== null) {
      ear.changed ||= ear.differs();
    }
  };
  ear.after = (event) => {
    if (event.isTrusted && ear.heard !== null) {
      if (ear.owed && ear.left !== null) {
        ear.left = ear.state();
      }
      ear.owed = false;
    }
  };
  ear.called = () => {
    ear.calls += 1;
  };
  // document.open() takes every listener of a document away: a call of a
  // name nobody can know tells whether this one's are still there.
  ear.hears = () => {
    const { calls } = ear;
    dispatchEvent(new Event(ear.call));
    return ear.calls !== calls;
  };
  addEventListener('keydown', ear.key, true);
  addEventListener('blur', ear.blur, true);
  addEventListener('beforeinput', ear.before, true);
  addEventListener('input', ear.after, true);
  addEventListener(ear.call, ear.called, true);
})()`;

/**
 * Notes the keys from now on. `at`: whether the document has the element the
 * keys go to: `field`, `list` for a `select`, whose open list takes keys that
 * no page hears of, `below` where they go to a frame of its. `deaf` where the
 * listener is no longer there: added again, it would come after the page's own.
 */
const beginOf = (turn: string) => `((turn) => {
  const ear = window.${NAME};
  if (ear === undefined || !ear.hears()) {
    return { id: '', at: 'deaf' };
  }
  const field = ear.active();
  const name = field?.localName;
  ear.begin(turn, field);
  const below = ['iframe', 'frame', 'object', 'embed'].includes(name);
  return {
    id: ear.id,
    at: !document.hasFocus() ? 'none' : below ? 'below' : name === 'select' ? 'list' : 'field',
  };
})(${JSON.stringify(turn)})`;

/** Whether what was heard is the first of the keys it is asked for, each at its place. */
const heardOf = (
  id: string,
  turn: string,
  keys: readonly (string | null)[],
) => `((id, turn, keys) => {
  const ear = window.${NAME};
  if (ear === undefined || ear.id !== id) {
    return { is: 'gone' };
  }
  const { heard } = ear;
  const first =
    ear.turn === turn &&
    heard.length <= keys.length &&
    heard.every((key, nth) =>
      keys[nth] === null ? Array.from(key).length === 1 : keys[nth] === key,
    );
  if (!ear.hears() || !first) {
    return { is: 'unknown' };
  }
  return {
    is: 'heard',
    count: heard.length,
    // A frame that lost the focus to another document keeps its element.
    moved: ear.strayed || ear.active() !== ear.field || !document.hasFocus(),
    changed: ear.changed || ear.differs(),
  };
})(${JSON.stringify(id)}, ${JSON.stringify(turn)}, ${JSON.stringify(keys)})`;

/** Forgets what it heard for this typing. */
const endOf = (turn: string) => `((turn) => {
  const ear = window.${NAME};
  if (ear?.turn === turn) {
    ear.end();
  }
})(${JSON.stringify(turn)})`;

/** The answer of `asked`, or `undefined` where none came in time or it failed. */
async function inTime<T>(asked: Promise<T>): Promise<T | undefined> {
  let timer: NodeJS.Timeout | undefined;
  const late = new Promise<undefined>((resolve) => {
    timer = setTimeout(() => {
      resolve(undefined);
    }, EAR_LIMIT_MS);
  });
  try {
    return await Promise.race([asked.catch((): undefined => undefined), late]);
  } finally {
    clearTimeout(timer);
  }
}

/** {@link KeyEar} for the open page of a browser that has {@link EAR_SCRIPT} in each document. */
export class PageKeyEar implements KeyEar {
  private turns = 0;

  /** @param documents the documents of the open page, its own first. */
  constructor(private readonly documents: () => readonly Listened[]) {}

  async begin(): Promise<Hearing> {
    this.turns += 1;
    const turn = String(this.turns);
    const asked: Listened[] = [];
    const begin = async (document: Listened) => {
      asked.push(document);
      const said = await inTime(document.evaluate<{ id: string; at: string }>(beginOf(turn)));
      return said === undefined ? null : { document, ...said };
    };
    const [own, ...frames] = this.documents();
    let found = own === undefined ? [] : [await begin(own)];
    if (found[0]?.at === 'below') {
      found = await Promise.all(frames.map(begin));
    }
    const at = found.filter((one) => one?.at === 'field' || one?.at === 'list');
    // The focus is in one document: with two that say so, or none, nobody can tell.
    const one = at.length === 1 ? at[0] : undefined;
    return {
      heard: async (keys) => {
        if (one === undefined || one === null) {
          return { is: 'unknown' };
        }
        if (one.at === 'list') {
          return { is: 'list' };
        }
        const said = one.document.evaluate<HeardKeys>(heardOf(one.id, turn, keys));
        return (await inTime(said)) ?? { is: 'unknown' };
      },
      end: () => {
        for (const document of asked) {
          void inTime(document.evaluate(endOf(turn)));
        }
      },
    };
  }
}
