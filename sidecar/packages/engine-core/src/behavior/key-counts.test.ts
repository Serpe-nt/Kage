import vm from 'node:vm';

import { describe, expect, it } from 'vitest';

import type { HeardKeys } from './device.js';
import { KeyCounts, type AskedDocument } from './key-counts.js';

/** An element with the focus, as far as the reader looks at one. */
interface Field {
  readonly localName: string;
  value?: string;
  selectionStart?: number | null;
  selectionEnd?: number | null;
  readonly shadowRoot?: { readonly activeElement: Field | null };
  readonly contentDocument?: object | null;
}

const input = (value = '', at: number | null = value.length): Field => ({
  localName: 'input',
  value,
  selectionStart: at,
  selectionEnd: at,
});

/** A document, and the numbers a browser keeps of its events. */
class FakeDocument implements AskedDocument {
  private readonly counts = new Map([
    ['keydown', 7],
    ['input', 4],
  ]);
  private world: vm.Context;
  document: object = {};
  focused = true;
  answers = true;
  asked = 0;

  constructor(public field: Field | null = input()) {
    this.world = this.goes();
  }

  /** Another document is there now. */
  goes(): vm.Context {
    const { field, focused } = { field: () => this.field, focused: () => this.focused };
    const world = { performance: { eventCounts: this.counts } };
    this.document = {
      defaultView: world,
      hasFocus: () => focused(),
      get activeElement() {
        return field();
      },
    };
    this.world = vm.createContext(Object.assign(world, { window: world, document: this.document }));
    return this.world;
  }

  private count(type: string): void {
    this.counts.set(type, (this.counts.get(type) ?? 0) + 1);
  }

  /** Keys the page is given, with what they do to the field. */
  types(...keys: string[]): void {
    for (const key of keys) {
      this.hears(1);
      if (key === 'Backspace') {
        this.count('input');
        const value = this.field?.value?.slice(0, -1) ?? '';
        Object.assign(this.field ?? {}, input(value));
      } else if (Array.from(key).length === 1) {
        this.count('input');
        this.puts(key);
      }
    }
  }

  /** Keys that put nothing in. */
  hears(keys: number): void {
    for (let nth = 0; nth < keys; nth += 1) {
      this.count('keydown');
    }
  }

  /** What goes into the field without a key's doing. */
  puts(letters: string): void {
    const { field } = this;
    if (typeof field?.value === 'string') {
      const from = field.selectionStart ?? field.value.length;
      const to = field.selectionEnd ?? from;
      field.value = field.value.slice(0, from) + letters + field.value.slice(to);
      if (field.selectionStart !== null) {
        field.selectionStart = field.selectionEnd = from + letters.length;
      }
    }
  }

  evaluate<T>(expression: string): Promise<T> {
    this.asked += 1;
    if (!this.answers) {
      return Promise.reject(new Error('the document went'));
    }
    const said = JSON.stringify(vm.runInContext(expression, this.world)) as string | undefined;
    return Promise.resolve((said === undefined ? undefined : JSON.parse(said)) as T);
  }
}

const list = (text: string) => Array.from(text);

const told = (count: number, more: object = {}) => ({
  is: 'heard',
  count,
  moved: false,
  changed: false,
  ...more,
});
const unknown = { is: 'unknown' };

/** What the reader says of `keys` once `does` happened to the page. */
async function said(
  does: (page: FakeDocument) => void,
  keys: readonly (string | null)[],
  page = new FakeDocument(),
): Promise<HeardKeys> {
  const hearing = await new KeyCounts(() => [page]).begin();
  does(page);
  const heard = await hearing.heard(keys);
  hearing.end();
  return heard;
}

describe('whether a field took a wrong key (F532)', () => {
  it('says so by what is in the field, and yes where nobody can tell', async () => {
    for (const [does, took] of [
      [
        (page: FakeDocument) => {
          page.types('x');
        },
        true,
      ],
      // A field that takes digits only, and one that writes its letters its own way.
      [
        (page: FakeDocument) => {
          page.hears(1);
        },
        false,
      ],
      [
        (page: FakeDocument) => {
          page.types('X');
        },
        true,
      ],
      [
        (page: FakeDocument) => {
          page.goes();
        },
        true,
      ],
    ] as const) {
      const page = new FakeDocument();
      const hearing = await new KeyCounts(() => [page]).begin();
      page.types('a', 'b');
      const slipped = await hearing.slip?.();
      does(page);
      expect(await slipped?.()).toBe(took);
      hearing.end();
    }
    const nowhere = new FakeDocument({ localName: 'body' });
    const hearing = await new KeyCounts(() => [nowhere]).begin();
    expect(await (await hearing.slip?.())?.()).toBe(true);
  });
});

describe('which keys the open page was given (F282)', () => {
  it('counts the keys since it began, and says where the next one would follow them', async () => {
    const abc = list('abc');
    for (const given of ['', 'a', 'ab', 'abc']) {
      const types = (page: FakeDocument) => {
        page.types(...list(given));
      };
      expect(await said(types, abc)).toEqual(told(given.length));
    }
    // Behind what was there, before it, and in the place of what was selected.
    for (const [value, from, to] of [
      ['xy', 2, 2],
      ['xy', 1, 1],
      ['xyz', 1, 2],
    ] as const) {
      const page = new FakeDocument({ ...input(value), selectionStart: from, selectionEnd: to });
      const types = (shown: FakeDocument) => {
        shown.types('a', 'b');
      };
      expect(await said(types, abc, page)).toEqual(told(2));
    }
    // Modifiers, a typing mistake taken back, an accent with its letter as one, and a space.
    const all = ['Shift', 'A', 'x', 'Backspace', 'Dead', 'e', 'Dead', ' ', 'b'];
    const types = (page: FakeDocument) => {
      page.types('Shift', 'A', 'x', 'Backspace', 'Dead', 'é', 'Dead', '^');
    };
    expect(await said(types, all)).toEqual(told(8));
  });

  it('goes on in a field whose page puts something between the letters, refuses some or writes them its own way', async () => {
    const formats = (page: FakeDocument) => {
      page.types('1', '2');
      page.puts(' ');
      page.types('3', '4');
    };
    expect(await said(formats, list('1234'))).toEqual(told(4));
    expect(await said(formats, list('12345'))).toEqual(told(4));
    const refuses = (page: FakeDocument) => {
      page.types('1');
      page.hears(1);
      page.types('2');
    };
    expect(await said(refuses, list('1x2'))).toEqual(told(3));
    const capitals = (page: FakeDocument) => {
      page.types('a', 'b');
      Object.assign(page.field ?? {}, input('AB'));
    };
    expect(await said(capitals, list('ab'))).toEqual(told(2));
    // It takes every key for itself.
    const takes = (page: FakeDocument) => {
      page.hears(3);
    };
    expect(await said(takes, list('abc'))).toEqual(told(3));
    expect(await said(takes, list('abc'), new FakeDocument({ localName: 'body' }))).toEqual(
      told(3),
    );
  });

  it('cannot tell which key is missing where the field does not show the others', async () => {
    const lost = (...given: string[]) => {
      return (page: FakeDocument) => {
        page.types(...given);
      };
    };
    for (const [given, sent] of [
      [
        ['a', 'c'],
        ['a', 'b', 'c'],
      ],
      [['b'], ['a', 'b']],
      // `Shift` is the one: its letter went in small.
      [['h'], ['Shift', 'H', 'i']],
      [
        ['a', 'b'],
        ['a', 'Shift', 'B'],
      ],
      [
        ['a', 'e'],
        ['a', 'Dead', 'e'],
      ],
    ] as const) {
      expect(await said(lost(...given), sent), sent.join(' ')).toEqual(unknown);
    }
    const nothing = (page: FakeDocument) => {
      page.hears(2);
    };
    expect(await said(nothing, list('abc'))).toEqual(unknown);
    expect(await said(nothing, list('abc'), new FakeDocument({ localName: 'body' }))).toEqual(
      unknown,
    );
    // More than were sent.
    expect(await said(nothing, ['a'])).toEqual(unknown);
    // None at all is no question.
    expect(await said(() => undefined, ['a'], new FakeDocument({ localName: 'body' }))).toEqual(
      told(0),
    );
    // A shortcut whose letter is missing.
    const control = (page: FakeDocument) => {
      page.hears(1);
    };
    expect(await said(control, ['Control', null])).toEqual(told(1));
  });

  it('sees that the page changed or selected what was typed', async () => {
    for (const now of [
      { selectionStart: 0 },
      { selectionStart: 0, selectionEnd: 0 },
      input(''),
      input('zz9'),
    ]) {
      const does = (page: FakeDocument) => {
        page.types('a', 'b');
        Object.assign(page.field ?? {}, now);
      };
      expect(await said(does, list('ab')), JSON.stringify(now)).toEqual(told(2, { changed: true }));
    }
    // The page writes its letters itself and the browser puts one in too; or it adds
    // something as it loses the focus.
    for (const added of ['b', '.00']) {
      const adds = (page: FakeDocument) => {
        page.types('a', 'b');
        page.puts(added);
      };
      expect(await said(adds, list('ab'))).toEqual(told(2, { changed: true }));
      expect(await said(adds, list('abc'))).toEqual(unknown);
    }
    const selects = (page: FakeDocument) => {
      page.types('a', 'b');
      Object.assign(page.field ?? {}, { selectionStart: 0 });
    };
    expect(await said(selects, list('abc'))).toEqual(told(2, { changed: true }));
    // What was there before the text belongs to it.
    const before = (page: FakeDocument) => {
      page.types('a');
      Object.assign(page.field ?? {}, input('a'));
    };
    expect(await said(before, list('a'), new FakeDocument(input('xy')))).toEqual(
      told(1, { changed: true }),
    );
    // An address's field does not say what is selected in it.
    const types = (page: FakeDocument) => {
      page.types('a', 'b');
    };
    for (const keys of ['ab', 'abc']) {
      expect(await said(types, list(keys), new FakeDocument(input('', null)))).toEqual(
        told(2, { changed: true }),
      );
    }
  });

  it('sees that the keys go elsewhere now', async () => {
    const [one, two] = [input(), input()];
    const root: { activeElement: Field | null } = { activeElement: one };
    const page = new FakeDocument({ localName: 'card-form', shadowRoot: root });
    const hearing = await new KeyCounts(() => [page]).begin();
    page.hears(1);
    Object.assign(one, input('a'));
    expect(await hearing.heard(list('ab'))).toEqual(told(1));
    root.activeElement = two;
    expect(await hearing.heard(list('ab'))).toEqual(told(1, { moved: true }));
    root.activeElement = one;
    page.focused = false;
    expect(await hearing.heard(list('ab'))).toEqual(told(1, { moved: true }));
  });

  it('asks the frame that has the field, and says where nobody can tell, a list or another document', async () => {
    // One it may look into is asked from its page.
    const inside = new FakeDocument();
    const near = new FakeDocument({ localName: 'iframe', contentDocument: inside.document });
    const types = () => {
      inside.types('a');
    };
    expect(await said(types, list('ab'), near)).toEqual(told(1));
    const [page, one, two] = [new FakeDocument(), new FakeDocument(), new FakeDocument()];
    const ear = new KeyCounts(() => [page, one, two]);
    one.focused = false;
    await ear.begin();
    expect([page.asked, one.asked, two.asked]).toEqual([1, 0, 0]);
    page.field = { localName: 'iframe', contentDocument: null };
    const far = await ear.begin();
    two.types('a');
    expect(await far.heard(list('ab'))).toEqual(told(1));
    // Two that say they have it, and a frame that does not answer.
    one.focused = true;
    expect(await (await ear.begin()).heard([])).toEqual(unknown);
    one.focused = false;
    two.answers = false;
    expect(await (await ear.begin()).heard([])).toEqual(unknown);
    page.field = { localName: 'select' };
    expect(await (await ear.begin()).heard([])).toEqual({ is: 'list' });
    expect(await (await new KeyCounts(() => []).begin()).heard([])).toEqual(unknown);
    const goes = (shown: FakeDocument) => {
      shown.goes();
    };
    expect(await said(goes, ['a'])).toEqual({ is: 'gone' });
    // The frame it looked into is another one.
    const leaves = () => {
      Object.assign((inside.document as { defaultView: object }).defaultView, { document: {} });
    };
    inside.field = input();
    expect(await said(leaves, ['a'], near)).toEqual({ is: 'gone' });
  });

  it('keeps nothing once a text ended, and a typing that ends late ends no other', async () => {
    const [page, frame] = [new FakeDocument(), new FakeDocument()];
    page.field = { localName: 'iframe', contentDocument: null };
    const ear = new KeyCounts(() => [page, frame]);
    const kept = 'typeof window.kageKeys';
    const [one, two] = [await ear.begin(), await ear.begin()];
    frame.types('a');
    one.end();
    expect(await one.heard(list('a'))).toEqual(unknown);
    expect(await two.heard(list('a'))).toEqual(told(1));
    two.end();
    expect([await page.evaluate(kept), await frame.evaluate(kept)]).toEqual([
      'undefined',
      'undefined',
    ]);
  });

  it('waits for no document that does not answer', async () => {
    const page = new FakeDocument();
    const hearing = await new KeyCounts(() => [page]).begin();
    page.evaluate = () => new Promise(() => undefined);
    const from = performance.now();
    expect(await hearing.heard(list('a'))).toEqual(unknown);
    expect(performance.now() - from).toBeLessThan(3000);
  });
});
