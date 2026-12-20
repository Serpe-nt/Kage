import { describe, expect, it, type TestAPI } from 'vitest';

import { testsOfPart } from './part.js';

/** A stand-in for vitest's `it` that writes down the tests it is given. */
function recorder() {
  const names: string[] = [];
  const define = (name: string) => void names.push(name);
  const api = Object.assign((name: string) => void names.push(name), {
    only: define,
    skipIf: () => define,
    each: (cases: readonly unknown[]) => (name: string) => {
      cases.forEach((value) => names.push(`${name} ${String(value)}`));
    },
  });
  return { names, api: api as unknown as TestAPI };
}

function suite(test: TestAPI) {
  test('a', () => undefined);
  test.skipIf(false)('b', () => undefined);
  test.each([1, 2])('c', () => undefined);
  test('d', () => undefined);
  test.only('e', () => undefined);
}

const definedIn = (part: string | undefined) => {
  const { names, api } = recorder();
  suite(testsOfPart(api, part));
  return names;
};

describe('the parts of a suite', () => {
  it('define every test once between them, each of them in turn', () => {
    expect(definedIn('1/2')).toEqual(['a', 'c 1', 'c 2', 'e']);
    expect(definedIn('2/2')).toEqual(['b', 'd']);
    for (const count of [1, 2, 3, 7]) {
      const all = Array.from({ length: count }, (_, at) =>
        definedIn(`${String(at + 1)}/${String(count)}`),
      ).flat();
      expect(all.toSorted()).toEqual(definedIn(undefined));
    }
  });

  it('are all of it where no part is named', () => {
    expect(definedIn(undefined)).toEqual(['a', 'b', 'c 1', 'c 2', 'd', 'e']);
    expect(definedIn('')).toEqual(definedIn(undefined));
  });

  it.each(['0/2', '3/2', '1', 'one/2', '1.5/2'])('are never %s', (part) => {
    expect(() => definedIn(part)).toThrow('a part is named index/count');
  });
});
