import vm from 'node:vm';

import { KeyCounts, type HeardKeys } from '@kage/engine-core';
import { describe, expect, it } from 'vitest';

import { judgeOf } from './key-ear.js';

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

/** A page, and the numbers a browser keeps of its events. */
class FakePage {
  private counts = new Map([
    ['keydown', 7],
    ['keypress', 4],
  ]);
  private world: vm.Context;
  document: object;
  answers = true;

  constructor(public field: Field | null = input()) {
    this.document = this.opened();
    this.world = this.loaded();
  }

  private opened(): object {
    const field = () => this.field;
    return {
      get activeElement() {
        return field();
      },
    };
  }

  private loaded(): vm.Context {
    const world = { performance: { eventCounts: this.counts }, document: this.document };
    return vm.createContext(Object.assign(world, { window: world, defaultView: world }));
  }

  /** Another document is there now. */
  goes(): void {
    this.document = this.opened();
    this.world = this.loaded();
  }

  private count(type: string): void {
    this.counts.set(type, (this.counts.get(type) ?? 0) + 1);
  }

  /** Letters the page is given, each key with its letter. */
  types(letters: string): void {
    for (const letter of letters) {
      this.hears(1);
      this.count('keypress');
      this.puts(letter);
    }
  }

  /** Keys whose letters do not come. */
  hears(keys: number): void {
    for (let nth = 0; nth < keys; nth += 1) {
      this.count('keydown');
    }
  }

  /** Letters that come without their keys. */
  presses(letters: number): void {
    for (let nth = 0; nth < letters; nth += 1) {
      this.count('keypress');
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

  readonly evaluate = <T>(expression: string): Promise<T> => {
    if (!this.answers) {
      return Promise.reject(new Error('the page went'));
    }
    const said = JSON.stringify(vm.runInContext(expression, this.world)) as string | undefined;
    return Promise.resolve((said === undefined ? undefined : JSON.parse(said)) as T);
  };
}

const earOf = (page: FakePage) => new KeyCounts(() => [page], { judge: judgeOf });

const list = (text: string) => Array.from(text);

const told = (count: number, more: object = {}) => ({
  is: 'heard',
  count,
  doubt: false,
  moved: false,
  changed: false,
  ...more,
});

/** What the reader says of `keys` once `does` happened to the page. */
async function said(
  does: (page: FakePage) => void,
  keys: readonly (string | null)[],
  { sure = 0, page = new FakePage() }: { sure?: number; page?: FakePage } = {},
): Promise<HeardKeys> {
  const hearing = await earOf(page).begin();
  does(page);
  const heard = await hearing.heard(keys, sure);
  hearing.end();
  return heard;
}

describe('which keys Chrome gave the open page (F357)', () => {
  it('counts the keys since it began, and says where the next letter would follow them', async () => {
    const abc = list('abc');
    expect(
      await said((page) => {
        page.types('abc');
      }, abc),
    ).toEqual(told(3));
    expect(
      await said((page) => {
        page.types('ab');
      }, abc),
    ).toEqual(told(2));
    expect(await said(() => undefined, abc)).toMatchObject({ count: 0, changed: false });
    // Behind what was there, before it, and in the place of what was selected.
    for (const [value, from, to] of [
      ['xy', 2, 2],
      ['xy', 1, 1],
      ['xyz', 1, 2],
    ] as const) {
      const page = new FakePage({ ...input(value), selectionStart: from, selectionEnd: to });
      expect(
        await said(
          (shown) => {
            shown.types('ab');
          },
          abc,
          { page },
        ),
      ).toEqual(told(2));
    }
    // What the page puts between the letters, and a typing mistake taken back.
    const formats = (page: FakePage) => {
      page.types('ab');
      page.puts(' ');
      page.types('c');
    };
    expect(await said(formats, list('abcd'))).toEqual(told(3));
    const typo = (page: FakePage) => {
      page.types('ax');
      page.hears(1);
      page.field = Object.assign(page.field ?? input(), input('a'));
      page.types('b');
    };
    expect(await said(typo, ['a', 'x', 'Backspace', 'b', 'c'])).toEqual(told(4));
  });

  it('says that a next letter would go wrong where the field shows not the keys given', async () => {
    const abc = list('abc');
    const changed = told(2, { changed: true });
    // One in the middle is missing; the page took them; it wrote the field anew, or selected in it.
    expect(
      await said((page) => {
        page.types('ac');
      }, abc),
    ).toEqual(changed);
    expect(
      await said(
        (page) => {
          page.hears(2);
        },
        abc,
        { sure: 1 },
      ),
    ).toEqual(changed);
    for (const now of [input('zz'), input('ab', 0), { ...input('ab'), selectionStart: 0 }]) {
      const rewrites = (page: FakePage) => {
        page.types('ab');
        Object.assign(page.field ?? {}, now);
      };
      expect(await said(rewrites, abc)).toEqual(changed);
    }
    // An address's field does not say where the next letter goes.
    const page = new FakePage(input('', null));
    expect(
      await said(
        (shown) => {
          shown.types('ab');
        },
        abc,
        { page },
      ),
    ).toEqual(changed);
    const leaves = (shown: FakePage) => {
      shown.types('ab');
      shown.field = input('ab');
    };
    expect(await said(leaves, abc)).toEqual(told(2, { moved: true }));
    // With every key given there is nothing to go on from.
    const all = (shown: FakePage) => {
      shown.types('abc');
      shown.field = input('c');
    };
    expect(await said(all, abc)).toEqual(told(3));
  });

  it('takes a key for given whose letter alone came, and keeps count after it', async () => {
    const page = new FakePage();
    const hearing = await earOf(page).begin();
    page.types('ab');
    page.puts('c');
    page.presses(1);
    expect(await hearing.heard(list('abcd'))).toEqual(told(3));
    expect(await hearing.heard(list('abcd'))).toEqual(told(3));
    page.types('d');
    expect(await hearing.heard(list('abcd'))).toEqual(told(4));
    // Where the field does not bear it out, nobody can tell.
    for (const [shows, keys] of [
      ['x', list('abc')],
      ['', list('abc')],
      ['e', ['a', 'b', 'Dead', 'e']],
    ] as const) {
      const other = (shown: FakePage) => {
        shown.types('ab');
        shown.puts(shows);
        shown.presses(1);
      };
      expect(await said(other, keys)).toEqual({ is: 'unknown' });
    }
    // Nor is one typed again that the page put in without a `keypress`.
    const own = (shown: FakePage) => {
      shown.types('ab');
      shown.puts('c');
    };
    expect(await said(own, list('abc'))).toEqual(told(2, { changed: true }));
  });

  it('doubts a letter whose key alone came, but for one sent long before', async () => {
    const abb = list('abb');
    const loses = (page: FakePage) => {
      page.types('ab');
      page.hears(1);
    };
    expect(await said(loses, abb, { sure: 2 })).toEqual(told(3, { doubt: true }));
    expect(await said(loses, abb, { sure: 3 })).toEqual(told(3));
    expect(
      await said(
        (page) => {
          page.hears(1);
        },
        ['a'],
      ),
    ).toEqual(told(1, { doubt: true }));
    // It is unknown which letter a shortcut gives.
    expect(
      await said(
        (page) => {
          page.hears(2);
        },
        ['Shift', null],
      ),
    ).toEqual(told(2, { doubt: true }));
  });

  it('does not doubt a page that takes its keys itself, refuses some, or has no place for letters', async () => {
    const abc = list('abc');
    expect(
      await said((page) => {
        page.hears(2);
      }, list('ab')),
    ).toEqual(told(2));
    // The first of them alone may as well be lost.
    expect(
      await said((page) => {
        page.hears(1);
      }, abc),
    ).toMatchObject({ count: 1, doubt: true });
    // It puts them in itself.
    const own = (page: FakePage) => {
      page.hears(3);
      page.puts('abc');
    };
    expect(await said(own, abc)).toEqual(told(3));
    const refuses = (page: FakePage) => {
      page.types('1');
      page.hears(1);
      page.types('23');
    };
    expect(await said(refuses, list('1a23'), { sure: 2 })).toEqual(told(4));
    // The refused one is among those in question.
    expect(await said(refuses, list('1a23'), { sure: 1 })).toEqual(told(4, { doubt: true }));
    const page = new FakePage({ localName: 'body' });
    expect(
      await said(
        (shown) => {
          shown.hears(1);
        },
        ['a'],
        { page },
      ),
    ).toEqual(told(1));
    // Enter is a key like `Tab`: the page may well have taken it.
    expect(
      await said(
        (shown) => {
          shown.hears(2);
        },
        ['Enter', 'Tab'],
      ),
    ).toEqual(told(2));
    const custom = new FakePage({ localName: 'my-field' });
    const alone = await said(
      (shown) => {
        shown.hears(1);
      },
      ['a'],
      { page: custom },
    );
    expect(alone).toEqual(told(1, { doubt: true }));
  });

  it('takes an accent for given only where the field shows its letter', async () => {
    for (const [shows, base, doubt] of [
      ['é', 'e', false],
      ['´e', 'e', true],
      ['e', 'e', true],
      ['´', 'e', true],
      ['É', 'E', false],
      ['^', ' ', false],
    ] as const) {
      const composes = (page: FakePage) => {
        page.types('a');
        page.hears(2);
        page.puts(shows);
      };
      const keys = ['a', 'Dead', base];
      expect(await said(composes, keys, { sure: 1 })).toEqual(told(3, { doubt }));
      expect(await said(composes, keys, { sure: 3 })).toEqual(told(3));
    }
    const goesOn = (page: FakePage) => {
      page.hears(2);
      page.puts('é');
      page.types('b');
    };
    expect(await said(goesOn, ['Dead', 'e', 'b', 'c'])).toEqual(told(3));
  });

  it('looks into shadow roots and the frames it may, and says where nobody can tell', async () => {
    const inside = new FakePage();
    const frame = { ...inside.document, defaultView: null as object | null };
    Object.defineProperty(frame, 'activeElement', { get: () => inside.field });
    frame.defaultView = {
      performance: {
        eventCounts: new Map([
          ['keydown', 0],
          ['keypress', 0],
        ]),
      },
      document: frame,
    };
    const { performance } = frame.defaultView as {
      performance: { eventCounts: Map<string, number> };
    };
    const page = new FakePage({ localName: 'iframe', contentDocument: frame });
    const types = () => {
      performance.eventCounts.set('keydown', 1).set('keypress', 1);
      inside.puts('a');
    };
    expect(await said(types, list('ab'), { page })).toEqual(told(1));
    const field = input();
    const shadow = new FakePage({ localName: 'my-field', shadowRoot: { activeElement: field } });
    const typesThere = (shown: FakePage) => {
      shown.types('a');
      Object.assign(field, input('a'));
    };
    expect(await said(typesThere, list('ab'), { page: shadow })).toEqual(told(1));
    for (const [at, is] of [
      [{ localName: 'iframe', contentDocument: null }, 'unknown'],
      [{ localName: 'select' }, 'list'],
    ] as const) {
      expect(await said(() => undefined, ['a'], { page: new FakePage(at) })).toEqual({ is });
    }
  });

  it('knows its own typing alone, and a document that is there no more', async () => {
    const abc = list('abc');
    expect(
      await said((page) => {
        page.types('abcd');
      }, abc),
    ).toEqual({ is: 'unknown' });
    const goes = (page: FakePage) => {
      page.goes();
    };
    expect(await said(goes, abc)).toEqual({ is: 'gone' });
    const hangs = (page: FakePage) => {
      page.answers = false;
    };
    expect(await said(hangs, abc)).toEqual({ is: 'unknown' });
    const page = new FakePage();
    page.answers = false;
    expect(await said(() => undefined, abc, { page })).toEqual({ is: 'unknown' });
    page.answers = true;
    const ear = earOf(page);
    const first = await ear.begin();
    const second = await ear.begin();
    // The first one's end does not end the second.
    first.end();
    page.types('ab');
    expect(await second.heard(abc)).toEqual(told(2));
    expect(await first.heard(abc)).toEqual({ is: 'gone' });
    second.end();
    expect(await second.heard(abc)).toEqual({ is: 'gone' });
  });
});
