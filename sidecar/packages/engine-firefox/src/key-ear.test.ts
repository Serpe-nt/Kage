import vm from 'node:vm';

import { describe, expect, it } from 'vitest';

import { EAR_SCRIPT, PageKeyEar } from './key-ear.js';

/** An element with the focus. */
interface Field {
  readonly localName: string;
  readonly shadowRoot?: { readonly activeElement: Field | null };
  value?: string;
  selectionStart?: number | null;
  selectionEnd?: number | null;
}

/** A document with the listener's script in it, as far as that reads one. */
class FakeDocument {
  private listeners: { type: string; hears: (event: object) => void }[] = [];
  field: Field | null = { localName: 'input' };
  focused = true;
  answers = true;
  asked = 0;
  private readonly world: vm.Context;

  constructor() {
    const world = {
      crypto: globalThis.crypto,
      addEventListener: (type: string, hears: (event: object) => void) => {
        if (!this.listeners.some((one) => one.type === type && one.hears === hears)) {
          this.listeners.push({ type, hears });
        }
      },
      dispatchEvent: (event: { type: string }) => {
        this.tell(event.type, event);
      },
      Event: class {
        constructor(readonly type: string) {}
      },
    };
    const { field, focused } = { field: () => this.field, focused: () => this.focused };
    Object.assign(world, {
      window: world,
      document: {
        get activeElement() {
          return field();
        },
        hasFocus: () => focused(),
      },
    });
    this.world = vm.createContext(world);
    vm.runInContext(EAR_SCRIPT, this.world);
  }

  tell(type: string, event: object): void {
    for (const one of this.listeners.filter((each) => each.type === type)) {
      one.hears(event);
    }
  }

  press(...keys: string[]): void {
    for (const key of keys) {
      this.tell('keydown', { key, isTrusted: true, repeat: false });
    }
  }

  /** A key of a script's, and one a held key repeats: no key of the hand's. */
  pretend(key: string): void {
    this.tell('keydown', { key, isTrusted: false, repeat: false });
    this.tell('keydown', { key, isTrusted: true, repeat: true });
  }

  /** `document.open()`. */
  open(): void {
    this.listeners = [];
  }

  /** A letter goes into the field, some time after its key. */
  insert(field: { value: string; selectionStart: number; selectionEnd: number }, letter: string) {
    this.tell('beforeinput', { isTrusted: true });
    const at = field.selectionStart + 1;
    const rest = field.value.slice(field.selectionEnd);
    field.value = field.value.slice(0, field.selectionStart) + letter + rest;
    Object.assign(field, { selectionStart: at, selectionEnd: at });
    this.tell('input', { isTrusted: true });
  }

  /** Another window takes the focus, and `back` is what the page does as it has it again. */
  away(back: () => void = () => undefined): void {
    this.tell('blur', { isTrusted: true });
    this.tell('blur', { isTrusted: true });
    back();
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

describe('what hears the keys of the open page (F282)', () => {
  const told = (count: number, more: object = {}) => ({
    is: 'heard',
    count,
    moved: false,
    changed: false,
    ...more,
  });

  it('counts the first keys a page was given, by their places, and says no key', async () => {
    const page = new FakeDocument();
    const ear = new PageKeyEar(() => [page]);
    page.press('x');
    const hearing = await ear.begin();
    page.press('h', 'e', 'l');
    page.pretend('l');
    expect(await hearing.heard(list('hello'))).toEqual(told(3));
    page.press('l', 'o');
    expect(await hearing.heard(list('hello'))).toEqual(told(5));
    page.field = { localName: 'input' };
    expect(await hearing.heard(list('hello'))).toEqual(told(5, { moved: true }));
    // A character nobody can say before is one, and no key of another kind.
    const any = await ear.begin();
    page.press('Dead', 'é', 'Shift', 'A');
    expect(await any.heard(['Dead', null, 'Shift', 'A', 'b'])).toEqual(told(4));
    expect(await any.heard([null, 'é', 'Shift', 'A', 'b'])).toEqual({ is: 'unknown' });
  });

  it('cannot tell where a key is missing before one that was heard, where others came, and once it hears no more', async () => {
    const page = new FakeDocument();
    const ear = new PageKeyEar(() => [page]);
    for (const [given, sent] of [
      ['helo', 'hello'],
      ['ello', 'hello'],
      ['hellox', 'hello'],
      ['hello', 'hell'],
    ] as const) {
      const hearing = await ear.begin();
      page.press(...list(given));
      expect(await hearing.heard(list(sent))).toEqual({ is: 'unknown' });
    }
    const hearing = await ear.begin();
    page.press('h', 'e');
    page.open();
    page.press('l');
    expect(await hearing.heard(list('hel'))).toEqual({ is: 'unknown' });
    // Nor for the next text: added again, it would come after the page's own listeners.
    const next = await ear.begin();
    page.press('a');
    expect(await next.heard(list('ab'))).toEqual({ is: 'unknown' });
  });

  it('hears the frame that has the field, and says where there is none, a list or another document', async () => {
    const [page, one, two] = [new FakeDocument(), new FakeDocument(), new FakeDocument()];
    const ear = new PageKeyEar(() => [page, one, two]);
    one.focused = false;
    await ear.begin();
    expect([page.asked, one.asked, two.asked]).toEqual([1, 0, 0]);
    page.field = { localName: 'iframe' };
    const inside = await ear.begin();
    two.press('a');
    expect(await inside.heard(list('ab'))).toEqual(told(1));
    // Two that say they have it, and a frame that does not answer.
    one.focused = true;
    expect(await (await ear.begin()).heard([])).toEqual({ is: 'unknown' });
    one.focused = false;
    two.answers = false;
    expect(await (await ear.begin()).heard([])).toEqual({ is: 'unknown' });
    page.field = { localName: 'select' };
    expect(await (await ear.begin()).heard([])).toEqual({ is: 'list' });
    page.field = { localName: 'input' };
    const documents = [page];
    const other = new PageKeyEar(() => documents);
    const hearing = await other.begin();
    // Another document came in its place.
    const next = new FakeDocument();
    page.evaluate = next.evaluate.bind(next);
    expect(await hearing.heard(list('a'))).toEqual({ is: 'gone' });
    documents.length = 0;
    expect(await (await other.begin()).heard([])).toEqual({ is: 'unknown' });
  });

  it('sees the focus inside a shadow root, out of a frame, and a key that went elsewhere meanwhile', async () => {
    const [page, frame] = [new FakeDocument(), new FakeDocument()];
    const ear = new PageKeyEar(() => [page, frame]);
    const [one, two]: Field[] = [{ localName: 'input' }, { localName: 'input' }];
    const root: { activeElement: Field | null } = { activeElement: one ?? null };
    page.field = { localName: 'card-form', shadowRoot: root };
    const first = await ear.begin();
    page.press('a');
    expect(await first.heard(list('abc'))).toEqual(told(1));
    root.activeElement = two ?? null;
    expect(await first.heard(list('abc'))).toEqual(told(1, { moved: true }));
    page.press('b');
    root.activeElement = one ?? null;
    expect(await first.heard(list('abc'))).toEqual(told(2, { moved: true }));
    // A field in a frame, whose page then puts the focus outside of it.
    root.activeElement = { localName: 'iframe' };
    const second = await ear.begin();
    frame.press('a');
    expect(await second.heard(list('ab'))).toEqual(told(1));
    frame.focused = false;
    expect(await second.heard(list('ab'))).toEqual(told(1, { moved: true }));
  });

  it('sees that the page changed or selected what is in the field while another window had the focus', async () => {
    const page = new FakeDocument();
    const ear = new PageKeyEar(() => [page]);
    const field = { localName: 'input', value: 'ab', selectionStart: 2, selectionEnd: 2 };
    const after = async (back: () => void) => {
      Object.assign(field, { value: 'ab', selectionStart: 2, selectionEnd: 2 });
      page.field = field;
      const hearing = await ear.begin();
      page.press('a', 'b');
      // The field as it is typed in is the hand's own doing.
      field.selectionStart = 2;
      page.away(back);
      const said = await hearing.heard(list('abc'));
      // A key that was on its way as the page changed it, and the page as it was again.
      page.press('c');
      Object.assign(field, { value: 'ab', selectionStart: 2, selectionEnd: 2 });
      return [said, await hearing.heard(list('abc'))];
    };
    expect(await after(() => undefined)).toEqual([told(2), told(3)]);
    for (const back of [
      () => (field.selectionStart = 0),
      () => Object.assign(field, { selectionStart: 0, selectionEnd: 0 }),
      () => (field.value = ''),
    ]) {
      expect(await after(back)).toEqual([told(2, { changed: true }), told(3, { changed: true })]);
    }
    // The focus goes between a key and its letter: that goes in all the same, or over what the page selected.
    for (const [selects, changed] of [
      [false, false],
      [true, true],
    ] as const) {
      Object.assign(field, { value: 'ab', selectionStart: 2, selectionEnd: 2 });
      const hearing = await ear.begin();
      page.press('a');
      page.away(() => {
        field.selectionStart = selects ? 0 : 2;
      });
      page.insert(field, 'c');
      expect(field.value).toBe(selects ? 'c' : 'abc');
      expect(await hearing.heard(list('ab'))).toEqual(told(1, { changed }));
    }
    // A letter that is in, and then the page's own change at the blur, which is told as input too.
    Object.assign(field, { value: 'ab', selectionStart: 2, selectionEnd: 2 });
    const own = await ear.begin();
    page.press('a');
    page.insert(field, 'c');
    page.away(() => {
      field.value = 'ab';
      page.tell('input', { isTrusted: true });
    });
    expect(await own.heard(list('ab'))).toEqual(told(1, { changed: true }));
    // An address's field does not say what is selected in it: nobody can tell, once it lost the focus.
    page.field = { localName: 'input', value: 'ab', selectionStart: null, selectionEnd: null };
    const hearing = await ear.begin();
    page.press('a');
    expect(await hearing.heard(list('ab'))).toEqual(told(1));
    page.away();
    expect(await hearing.heard(list('ab'))).toEqual(told(1, { changed: true }));
  });

  it('forgets at the end in every document it asked, and a typing that ends late ends no other', async () => {
    const [page, frame] = [new FakeDocument(), new FakeDocument()];
    page.field = { localName: 'iframe' };
    const ear = new PageKeyEar(() => [page, frame]);
    const kept = '[window.kageKeys.heard, window.kageKeys.field]';
    const [one, two] = [await ear.begin(), await ear.begin()];
    frame.press('a');
    one.end();
    expect(await one.heard(list('a'))).toEqual({ is: 'unknown' });
    expect(await two.heard(list('a'))).toEqual(told(1));
    two.end();
    expect(await frame.evaluate(kept)).toEqual([null, null]);
    expect(await page.evaluate(kept)).toEqual([null, null]);
    frame.press('b');
    expect(await frame.evaluate(kept)).toEqual([null, null]);
    expect(await two.heard([])).toEqual({ is: 'unknown' });
  });

  it('waits for no document that does not answer', async () => {
    const page = new FakeDocument();
    const hearing = await new PageKeyEar(() => [page]).begin();
    page.evaluate = () => new Promise(() => undefined);
    const from = performance.now();
    expect(await hearing.heard(list('a'))).toEqual({ is: 'unknown' });
    expect(performance.now() - from).toBeLessThan(3000);
  });
});
